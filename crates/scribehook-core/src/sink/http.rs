//! The HTTP destination adapter: POST the encoded payload, any 2xx is success.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use url::Url;

use super::Sink;
use crate::clock::Clock;
use crate::destination::{AuthMode, DEFAULT_TIMEOUT_SECS, PayloadFormat};
use crate::errors::{Stage, StageError, classify_transport, retry_after, transport_kind};
use crate::http_client::HttpContext;
use crate::jobs::PartsSent;
use crate::payload::{Payload, encode, sign};

const DESTINATION_SERVICE: &str = "destination";
/// Redirects followed for one delivery at most.
const MAX_REDIRECTS: usize = 5;

/// How a delivery talks to its webhook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpOptions {
    /// How long to wait for the answer.
    pub timeout: Duration,
    /// Follow a redirect ([`redirect_policy`] says which).
    pub follow_redirects: bool,
}

impl Default for HttpOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            follow_redirects: false,
        }
    }
}

/// Which redirects a delivery follows: none unless `follow`. Then up to
/// [`MAX_REDIRECTS`], never from https to http, and:
/// - to another host only a 301, 302 or 303 (the webhook has taken the note and points
///   at its answer, as a Google Apps Script web app does), and only without a secret
///   header (`secret_header`: a token header). A 307 or 308 there would post the note
///   to a host the user never named.
/// - on the same host, the first answer only as a 307 or 308, which posts the note
///   again. A 301, 302 or 303 there turns the POST into a GET without the note (a
///   missing slash, http to https): following it would count a note that never arrived
///   as delivered, so the URL must be fixed instead.
pub(crate) fn redirect_policy(follow: bool, secret_header: bool) -> reqwest::redirect::Policy {
    if !follow {
        return reqwest::redirect::Policy::none();
    }
    reqwest::redirect::Policy::custom(move |attempt| {
        let from = attempt.previous().last().cloned();
        let to = attempt.url();
        let downgrade = from
            .as_ref()
            .is_some_and(|f| f.scheme() == "https" && to.scheme() != "https");
        let other_host = from.as_ref().is_some_and(|f| f.host_str() != to.host_str());
        let resends_body = matches!(attempt.status().as_u16(), 307 | 308);
        // `previous` holds the URLs asked so far: one means the POST itself was answered.
        let answers_the_post = attempt.previous().len() == 1;
        let refused = attempt.previous().len() > MAX_REDIRECTS
            || downgrade
            || (other_host && (secret_header || resends_body))
            || (!other_host && answers_the_post && !resends_body);
        if refused {
            attempt.stop()
        } else {
            attempt.follow()
        }
    })
}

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
    /// How long to wait for the answer.
    timeout: Duration,
    /// Signs the request and reads `Retry-After`.
    clock: Arc<dyn Clock>,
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
    /// secret. Uses clients of its own and the wall clock, waits [`DEFAULT_TIMEOUT_SECS`]
    /// for the answer and never follows redirects (for tests; the app shares one
    /// [`HttpContext`]).
    pub fn new(url: String, format: PayloadFormat, auth: AuthMode, secret: Option<String>) -> Self {
        Self::with_options(
            url,
            format,
            auth,
            secret,
            HttpOptions::default(),
            &HttpContext::system(),
        )
    }

    /// [`HttpSink::new`] with `options`, on the clients and clock of `http`.
    pub fn with_options(
        url: String,
        format: PayloadFormat,
        auth: AuthMode,
        secret: Option<String>,
        options: HttpOptions,
        http: &HttpContext,
    ) -> Self {
        let secret_header = matches!(auth, AuthMode::HeaderToken { .. });
        Self {
            url: Url::parse(&url).ok(),
            format,
            auth,
            secret,
            client: http.delivery(options.follow_redirects, secret_header),
            timeout: options.timeout,
            clock: http.clock(),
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
                let ts = self.clock.now().timestamp();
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
    async fn deliver_from(&self, p: &Payload, progress: &mut PartsSent) -> Result<(), StageError> {
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| config_err("http client unavailable"))?;
        let url = self
            .url
            .as_ref()
            .ok_or_else(|| config_err("invalid destination URL"))?;
        let bodies = encode(self.format, p);
        let n = bodies.len();
        let of = u32::try_from(n).unwrap_or(u32::MAX);
        if progress.of != of {
            *progress = PartsSent { sent: 0, of };
        }
        for (k, body) in bodies.into_iter().enumerate().skip(progress.sent as usize) {
            // One message keeps the job id as its key; each part of a split note has its own.
            let key = if n == 1 {
                p.id.clone()
            } else {
                format!("{}-{}", p.id, k + 1)
            };
            self.post(client, url.clone(), body, &key).await?;
            progress.sent += 1;
        }
        Ok(())
    }
}

impl HttpSink {
    /// Posts one message body; any 2xx is success.
    async fn post(
        &self,
        client: &Client,
        url: Url,
        body: Vec<u8>,
        key: &str,
    ) -> Result<(), StageError> {
        let host = self.host();
        let idem = HeaderValue::from_str(key).map_err(|_| config_err("invalid idempotency key"))?;

        let mut req = client
            .post(url)
            .header(CONTENT_TYPE, "application/json; charset=utf-8")
            .header(IDEMPOTENCY_KEY, idem)
            .timeout(self.timeout);
        for (name, value) in self.auth_headers(&body)? {
            req = req.header(name, value);
        }
        let result = req.body(body).send().await;

        let resp = result.map_err(|e| {
            let e = e.without_url();
            let kind = transport_kind(&e);
            tracing::warn!(host, kind, "destination delivery failed");
            // Connected and sent, then no answer in time: the webhook may be running it.
            if e.is_timeout() && !e.is_connect() {
                return StageError::no_answer();
            }
            StageError::new(Stage::Delivery, classify_transport(&e), None, kind)
        })?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let err = StageError::http(Stage::Delivery, status.as_u16(), DESTINATION_SERVICE)
            .with_retry_after(retry_after(resp.headers(), self.clock.now()));
        tracing::warn!(
            host,
            status = status.as_u16(),
            "destination rejected delivery"
        );
        Err(err)
    }
}
