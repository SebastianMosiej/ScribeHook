//! The HTTP destination adapter: POST the encoded payload, any 2xx is success.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use url::Url;

use super::Sink;
use crate::destination::{AuthMode, PayloadFormat};
use crate::errors::{Stage, StageError, classify_transport, retry_after, transport_kind};
use crate::payload::{Payload, encode, sign};

const TOTAL_TIMEOUT: Duration = Duration::from_secs(30);
const DESTINATION_SERVICE: &str = "destination";

const IDEMPOTENCY_KEY: &str = "idempotency-key";
const TIMESTAMP_HEADER: &str = "x-scribehook-timestamp";
const SIGNATURE_HEADER: &str = "x-scribehook-signature";

/// Headers a token header may not override: ours, plus framing and hop-by-hop headers.
const RESERVED_HEADERS: [&str; 14] = [
    "content-type",
    IDEMPOTENCY_KEY,
    TIMESTAMP_HEADER,
    SIGNATURE_HEADER,
    "host",
    "content-length",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "proxy-connection",
    "proxy-authorization",
];

pub(super) fn config_err(detail: &str) -> StageError {
    StageError::config(Stage::Delivery, detail)
}

/// The signing secret: `None` when absent or empty.
fn normalize(secret: Option<&str>) -> Option<&str> {
    secret.filter(|s| !s.is_empty())
}

/// Validates an auth mode and its secret: the one place `HeaderToken` rules live. Returns
/// the token header (name, sensitive value) for `HeaderToken`, `None` otherwise.
pub(super) fn validate_auth(
    auth: &AuthMode,
    secret: Option<&str>,
) -> Result<Option<(HeaderName, HeaderValue)>, StageError> {
    let AuthMode::HeaderToken { header } = auth else {
        return Ok(None);
    };
    let name = HeaderName::from_bytes(header.as_bytes())
        .ok()
        // `HeaderName` is always lowercase.
        .filter(|n| !RESERVED_HEADERS.contains(&n.as_str()))
        .ok_or_else(|| config_err("invalid auth header name"))?;
    let secret = normalize(secret).ok_or_else(|| config_err("auth token missing"))?;
    let mut value = HeaderValue::from_str(secret).map_err(|_| config_err("invalid auth token"))?;
    value.set_sensitive(true);
    Ok(Some((name, value)))
}

/// Posts the payload to a webhook URL. The URL is a secret (Make and Zapier embed their
/// token in it), so it is never logged, put in an error, or shown by `Debug`.
pub struct HttpSink {
    /// `None` if the configured URL is unusable (`deliver` returns Config).
    url: Option<Url>,
    format: PayloadFormat,
    auth: AuthMode,
    secret: Option<String>,
    /// `None` if the HTTP client could not be built (reported as a Config error).
    client: Option<Client>,
}

impl fmt::Debug for HttpSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpSink")
            .field("host", &self.host())
            .field("format", &self.format)
            .field("auth", &self.auth)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .finish_non_exhaustive()
    }
}

impl HttpSink {
    /// Prefer [`super::build_sink`]: `new` defers all validation to `deliver`, which
    /// returns Config for an unusable URL, header name or token. Secret semantics: `Hmac`
    /// with `None` or an empty secret sends unsigned; `HeaderToken` requires a non-empty
    /// secret. The client has a 15 s connect and 30 s total timeout and never follows
    /// redirects.
    pub fn new(url: String, format: PayloadFormat, auth: AuthMode, secret: Option<String>) -> Self {
        Self {
            url: Url::parse(&url).ok(),
            format,
            auth,
            secret,
            client: crate::http_client::build(Some(TOTAL_TIMEOUT), "destination"),
        }
    }

    /// Host only, safe to log.
    fn host(&self) -> &str {
        self.url
            .as_ref()
            .and_then(Url::host_str)
            .unwrap_or("<invalid>")
    }

    /// The auth headers for `body`. The ONE match on [`AuthMode`].
    fn auth_headers(&self, body: &[u8]) -> Result<Vec<(HeaderName, HeaderValue)>, StageError> {
        match &self.auth {
            AuthMode::None => Ok(Vec::new()),
            // Signing is optional: without a secret no signature headers are sent.
            AuthMode::Hmac => {
                let Some(secret) = normalize(self.secret.as_deref()) else {
                    return Ok(Vec::new());
                };
                let ts = chrono::Utc::now().timestamp();
                let mut sig = HeaderValue::from_str(&sign(secret.as_bytes(), ts, body))
                    .map_err(|_| config_err("invalid signature"))?;
                sig.set_sensitive(true);
                Ok(vec![
                    (
                        HeaderName::from_static(TIMESTAMP_HEADER),
                        HeaderValue::from(ts),
                    ),
                    (HeaderName::from_static(SIGNATURE_HEADER), sig),
                ])
            }
            AuthMode::HeaderToken { .. } => Ok(validate_auth(&self.auth, self.secret.as_deref())?
                .into_iter()
                .collect()),
        }
    }
}

#[async_trait]
impl Sink for HttpSink {
    async fn deliver(&self, p: &Payload) -> Result<(), StageError> {
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| config_err("http client unavailable"))?;
        let url = self
            .url
            .clone()
            .ok_or_else(|| config_err("invalid destination URL"))?;
        let host = self.host();
        let body = encode(self.format, p);
        let idem =
            HeaderValue::from_str(&p.id).map_err(|_| config_err("invalid idempotency key"))?;

        let mut req = client
            .post(url)
            .header(CONTENT_TYPE, "application/json; charset=utf-8")
            .header(IDEMPOTENCY_KEY, idem);
        for (name, value) in self.auth_headers(&body)? {
            req = req.header(name, value);
        }
        let result = req.body(body).send().await;

        let resp = result.map_err(|e| {
            let e = e.without_url();
            let class = classify_transport(&e);
            let kind = transport_kind(&e);
            tracing::warn!(host, kind, "destination delivery failed");
            StageError::new(Stage::Delivery, class, None, kind)
        })?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let err = StageError::http(Stage::Delivery, status.as_u16(), DESTINATION_SERVICE)
            .with_retry_after(retry_after(resp.headers(), chrono::Utc::now()));
        tracing::warn!(
            host,
            status = status.as_u16(),
            "destination rejected delivery"
        );
        Err(err)
    }
}
