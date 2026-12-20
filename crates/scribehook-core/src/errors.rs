//! Error classification: the single table mapping HTTP, transport and local file
//! failures to an [`ErrorClass`].

use chrono::{DateTime, Utc};
use reqwest::header::{HeaderMap, RETRY_AFTER};
use serde::{Deserialize, Serialize};
use std::io;
use std::time::Duration;

/// The longest server-asked wait honoured: the longest step of the retry schedule.
pub const MAX_RETRY_AFTER: Duration = crate::retry::TAIL;

/// The detail of a delivery that was sent but got no answer in time. Only text: what the
/// error means is its [`ErrorKind`] (a job saved before the kind existed is read by it).
const NO_ANSWER: &str = "no answer";
/// The wait before retrying a delivery that got no answer: the webhook may have run it
/// (most do not deduplicate by `Idempotency-Key`), so it is not repeated soon.
pub const NO_ANSWER_WAIT: Duration = Duration::from_secs(600);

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

/// What a failure means for retrying and for the hints shown, kept apart from the
/// wording of `detail` so that rewording it never changes how a saved job is handled.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// A delivery that was sent but got no answer in time: the webhook may have run it.
    NoAnswer,
    /// A webhook answered with a redirect that was not followed (3xx).
    Redirect,
    /// Anything else, and a kind a newer build wrote.
    #[default]
    #[serde(other)]
    Other,
}

impl ErrorKind {
    /// Redirect for a delivery's 3xx status, otherwise Other.
    fn of(stage: Stage, http_status: Option<u16>) -> Self {
        if stage == Stage::Delivery && http_status.is_some_and(is_redirect_status) {
            Self::Redirect
        } else {
            Self::Other
        }
    }
}

/// A classified failure of one pipeline stage (persisted in job.json).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredStageError")]
pub struct StageError {
    pub stage: Stage,
    pub class: ErrorClass,
    pub http_status: Option<u16>,
    /// Short description. Never secrets, URLs with credentials, or transcript text.
    pub detail: String,
    /// The wait the server asked for (`Retry-After`), in seconds; the retry waits at least
    /// this long.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
    /// What the failure means for its retry and hints (see [`ErrorKind`]); `class` says
    /// how it is handled (retried, a settings problem, rejected content).
    pub kind: ErrorKind,
}

/// A [`StageError`] as read from job.json, where one saved before the kind existed has
/// none: it is derived once from the other fields, as they were then read.
#[derive(Deserialize)]
struct StoredStageError {
    stage: Stage,
    class: ErrorClass,
    http_status: Option<u16>,
    detail: String,
    #[serde(default)]
    retry_after_secs: Option<u64>,
    /// Absent (or null) in a file saved before the kind existed; an unknown kind is
    /// already `Other` here.
    #[serde(default)]
    kind: Option<ErrorKind>,
}

impl From<StoredStageError> for StageError {
    fn from(s: StoredStageError) -> Self {
        let kind = s.kind.unwrap_or_else(|| {
            if s.stage == Stage::Delivery && s.http_status.is_none() && s.detail == NO_ANSWER {
                ErrorKind::NoAnswer
            } else {
                ErrorKind::of(s.stage, s.http_status)
            }
        });
        Self {
            stage: s.stage,
            class: s.class,
            http_status: s.http_status,
            detail: s.detail,
            retry_after_secs: s.retry_after_secs,
            kind,
        }
    }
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
            retry_after_secs: None,
            kind: ErrorKind::of(stage, http_status),
        }
    }

    /// A delivery that was sent but got no answer in time: it may have arrived, so it is
    /// retried only after [`NO_ANSWER_WAIT`].
    pub fn no_answer() -> Self {
        Self {
            kind: ErrorKind::NoAnswer,
            ..Self::retryable(Stage::Delivery, NO_ANSWER).with_retry_after(Some(NO_ANSWER_WAIT))
        }
    }

    /// A webhook answered with a redirect that was not followed (3xx): fixing the URL or
    /// the Follow redirects option is the cure, so such a note waits for Retry.
    pub fn is_redirect(&self) -> bool {
        self.kind == ErrorKind::Redirect
    }

    /// True for [`StageError::no_answer`]: the webhook may already have run.
    pub fn may_have_arrived(&self) -> bool {
        self.kind == ErrorKind::NoAnswer
    }

    /// The same error with the wait the server asked for.
    pub fn with_retry_after(mut self, wait: Option<Duration>) -> Self {
        self.retry_after_secs = wait.map(|w| w.as_secs());
        self
    }

    /// The wait the server asked for.
    pub fn retry_after(&self) -> Option<Duration> {
        self.retry_after_secs.map(Duration::from_secs)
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
        s if is_redirect_status(s) => ErrorClass::Config,
        _ => ErrorClass::Content,
    }
}

/// A redirect (3xx) status.
pub fn is_redirect_status(status: u16) -> bool {
    (300..400).contains(&status)
}

/// The wait a response's `Retry-After` header asks for: seconds, or an HTTP date after
/// `now`. At most [`MAX_RETRY_AFTER`]; `None` without a usable header.
pub fn retry_after(headers: &HeaderMap, now: DateTime<Utc>) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    let wait = match value.parse::<u64>() {
        Ok(secs) => Duration::from_secs(secs),
        Err(_) => {
            let at = DateTime::parse_from_rfc2822(value).ok()?;
            (at.with_timezone(&Utc) - now).to_std().ok()?
        }
    };
    Some(wait.min(MAX_RETRY_AFTER))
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
    use reqwest::header::HeaderValue;

    fn read(json: &str) -> StageError {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn an_error_saved_before_the_kind_existed_gets_it_from_its_fields() {
        let no_answer = read(
            r#"{"stage":"delivery","class":"retryable","http_status":null,"detail":"no answer"}"#,
        );
        assert!(no_answer.may_have_arrived());
        let redirect = read(
            r#"{"stage":"delivery","class":"config","http_status":302,"detail":"HTTP 302 from webhook"}"#,
        );
        assert!(redirect.is_redirect());
        let other = read(
            r#"{"stage":"transcription","class":"retryable","http_status":null,"detail":"no answer"}"#,
        );
        assert_eq!(other.kind, ErrorKind::Other);
    }

    #[test]
    fn the_kind_not_the_wording_says_what_an_error_means() {
        let mut e = StageError::no_answer();
        e.detail = "reworded".into();
        let back = read(&serde_json::to_string(&e).unwrap());
        assert!(back.may_have_arrived());
        assert_eq!(back, e);
        let newer = read(
            r#"{"stage":"delivery","class":"retryable","http_status":null,"detail":"no answer","kind":"from_the_future"}"#,
        );
        assert_eq!(
            newer.kind,
            ErrorKind::Other,
            "a newer kind is kept as Other"
        );
        assert!(StageError::http(Stage::Delivery, 307, "webhook").is_redirect());
        assert!(!StageError::http(Stage::Transcription, 307, "ElevenLabs").is_redirect());
    }

    fn asking(value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(RETRY_AFTER, HeaderValue::from_str(value).unwrap());
        h
    }

    #[test]
    fn retry_after_reads_seconds_and_dates_and_is_capped() {
        let now = DateTime::parse_from_rfc3339("2026-01-02T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let secs = |v| retry_after(&asking(v), now).map(|d| d.as_secs());
        assert_eq!(secs("120"), Some(120));
        assert_eq!(secs(" 0 "), Some(0));
        assert_eq!(secs("Fri, 02 Jan 2026 10:05:00 GMT"), Some(300));
        assert_eq!(secs("999999"), Some(MAX_RETRY_AFTER.as_secs()));
        assert_eq!(secs("Fri, 02 Jan 2026 09:00:00 GMT"), None, "in the past");
        assert_eq!(secs("soon"), None);
        assert_eq!(retry_after(&HeaderMap::new(), now), None);
    }

    #[test]
    fn a_stage_error_without_a_wait_is_saved_as_before() {
        let e = StageError::http(Stage::Delivery, 503, "destination");
        let json = serde_json::to_string(&e).unwrap();
        assert!(!json.contains("retry_after"), "{json}");
        let back: StageError = serde_json::from_str(&json).unwrap();
        assert_eq!(back.retry_after(), None);
        let waiting = e.with_retry_after(Some(Duration::from_secs(90)));
        let back: StageError =
            serde_json::from_str(&serde_json::to_string(&waiting).unwrap()).unwrap();
        assert_eq!(back.retry_after(), Some(Duration::from_secs(90)));
    }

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
