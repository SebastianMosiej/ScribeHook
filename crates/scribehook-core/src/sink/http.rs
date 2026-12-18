//! The HTTP destination adapter: POST the encoded payload, any 2xx is success.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};

use super::Sink;
use crate::destination::{AuthMode, PayloadFormat};
use crate::errors::{ErrorClass, Stage, StageError, classify_transport, transport_kind};
use crate::payload::{Payload, encode, sign};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(30);
const SERVICE: &str = "destination";

const IDEMPOTENCY_KEY: &str = "idempotency-key";
const TIMESTAMP_HEADER: &str = "x-scribehook-timestamp";
const SIGNATURE_HEADER: &str = "x-scribehook-signature";

/// Headers a token header may not override.
const RESERVED_HEADERS: [&str; 6] = [
    "content-type",
    IDEMPOTENCY_KEY,
    TIMESTAMP_HEADER,
    SIGNATURE_HEADER,
    "host",
    "content-length",
];

pub(super) fn config_err(detail: &str) -> StageError {
    StageError::new(Stage::Delivery, ErrorClass::Config, None, detail)
}

/// Validates the `HeaderToken` header name: a legal HTTP name that is not reserved.
pub(super) fn token_header_name(name: &str) -> Result<HeaderName, StageError> {
    let invalid = || config_err("invalid auth header name");
    let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid())?;
    // `HeaderName` is always lowercase.
    if RESERVED_HEADERS.contains(&name.as_str()) {
        return Err(invalid());
    }
    Ok(name)
}

/// Posts the payload to a webhook URL. The URL is a secret (Make and Zapier embed their
/// token in it), so it is never logged, put in an error, or shown by `Debug`.
pub struct HttpSink {
    url: String,
    format: PayloadFormat,
    auth: AuthMode,
    secret: Option<String>,
    /// `None` if the HTTP client could not be built (reported as a Config error).
    client: Option<Client>,
}

impl fmt::Debug for HttpSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let auth = match &self.auth {
            AuthMode::None => "none".to_owned(),
            AuthMode::Hmac => "hmac".to_owned(),
            AuthMode::HeaderToken { header } => format!("header_token({header})"),
        };
        f.debug_struct("HttpSink")
            .field("host", &host_of(&self.url))
            .field("format", &self.format)
            .field("auth", &auth)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .finish_non_exhaustive()
    }
}

/// Host part only, safe to log.
fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "<invalid>".to_owned())
}

impl HttpSink {
    /// Builds the HTTP client (15 s connect, 30 s total, redirects disabled so a POST is
    /// never turned into a GET and credentials never follow a redirect).
    pub fn new(url: String, format: PayloadFormat, auth: AuthMode, secret: Option<String>) -> Self {
        let client = match Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TOTAL_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
        {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::error!(
                    kind = transport_kind(&e),
                    "failed to build destination HTTP client"
                );
                None
            }
        };
        Self {
            url,
            format,
            auth,
            secret,
            client,
        }
    }

    /// The auth headers for `body`. The ONE match on [`AuthMode`].
    fn auth_headers(&self, body: &[u8]) -> Result<Vec<(HeaderName, HeaderValue)>, StageError> {
        let secret = self.secret.as_deref().filter(|s| !s.is_empty());
        match &self.auth {
            AuthMode::None => Ok(Vec::new()),
            // Signing is optional: without a secret no signature headers are sent.
            AuthMode::Hmac => {
                let Some(secret) = secret else {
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
            AuthMode::HeaderToken { header } => {
                let name = token_header_name(header)?;
                let secret = secret.ok_or_else(|| config_err("auth token missing"))?;
                let mut value =
                    HeaderValue::from_str(secret).map_err(|_| config_err("invalid auth token"))?;
                value.set_sensitive(true);
                Ok(vec![(name, value)])
            }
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
        let url = url::Url::parse(&self.url).map_err(|_| config_err("invalid destination URL"))?;
        let host = host_of(&self.url);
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
            tracing::warn!(host = %host, kind, "destination delivery failed");
            StageError::new(Stage::Delivery, class, None, kind)
        })?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let err = StageError::http(Stage::Delivery, status.as_u16(), SERVICE);
        tracing::warn!(host = %host, status = status.as_u16(), "destination rejected delivery");
        Err(err)
    }
}
