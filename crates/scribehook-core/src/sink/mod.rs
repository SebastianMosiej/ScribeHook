//! Delivery destinations: one HTTP adapter, one factory, one resolver.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;

use crate::destination::{AuthMode, Destination, DestinationId, DestinationKind};
use crate::errors::{Stage, StageError};
use crate::http_client::HttpContext;
use chrono::{DateTime, FixedOffset};

use crate::payload::{Payload, test_payload};
use crate::secrets::{SecretKey, SecretStore};
use crate::settings;

mod http;

pub(crate) use http::redirect_policy;
pub use http::{HttpOptions, HttpSink};
use http::{config_err, validate_auth};

/// A place a finished transcript is delivered to. Errors are classified for the retry
/// policy and never contain the URL, secrets, response bodies or transcript text.
/// Success is any 2xx. `Config`: a 3xx (redirects are not followed), 401/403/404, or an
/// unusable URL, client or credentials. `Retryable`: network failures and 408/429/5xx.
/// `Content`: other 4xx.
#[async_trait]
pub trait Sink: Send + Sync {
    async fn deliver(&self, p: &Payload) -> Result<(), StageError>;
}

/// Looks up the sink for a job's snapshotted destination.
#[async_trait]
pub trait SinkResolver: Send + Sync {
    /// An unknown destination is a `Config` error.
    async fn sink_for(&self, id: &DestinationId) -> Result<Arc<dyn Sink>, StageError>;
}

/// THE factory: builds the sink for a destination from its settings entry and its
/// Credential Manager secrets, on the shared clients and clock of `http`. Failures are
/// `Config` errors; none include the URL.
pub fn build_sink(
    http: &HttpContext,
    d: &Destination,
    secrets: &dyn SecretStore,
) -> Result<Arc<dyn Sink>, StageError> {
    let unavailable = |_| config_err("secret store unavailable");
    let url = secrets
        .get(&SecretKey::DestinationUrl(d.id.clone()))
        .map_err(unavailable)?
        .filter(|u| !u.is_empty())
        .ok_or_else(|| config_err("destination URL missing"))?;
    let parsed = url::Url::parse(&url).map_err(|_| config_err("invalid destination URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(config_err("destination URL must be http or https"));
    }

    // Only modes that use a secret read it, so a store failure cannot block `None`.
    let secret = match d.auth {
        AuthMode::None => None,
        AuthMode::Hmac | AuthMode::HeaderToken { .. } => secrets
            .get(&SecretKey::DestinationSecret(d.id.clone()))
            .map_err(unavailable)?,
    };
    validate_auth(&d.auth, secret.as_deref())?;

    match d.kind {
        // Every kind posts the encoded payload over HTTP in v1. A platform that needs a
        // different adapter adds its own arm here.
        DestinationKind::Generic
        | DestinationKind::Make
        | DestinationKind::Zapier
        | DestinationKind::N8n
        | DestinationKind::Discord
        | DestinationKind::Slack
        | DestinationKind::Teams => Ok(Arc::new(HttpSink::with_options(
            url,
            d.payload_format,
            d.auth.clone(),
            secret,
            HttpOptions {
                timeout: d.timeout(),
                follow_redirects: d.follow_redirects,
            },
            http,
        ))),
    }
}

/// Sends the test message (§6.6 "Test webhook") stamped `now` to `sink`.
pub async fn send_test(
    sink: &dyn Sink,
    source: &str,
    now: DateTime<FixedOffset>,
) -> Result<(), StageError> {
    sink.deliver(&test_payload(source, now)).await
}

/// Resolves sinks from the current settings file and the secret store.
pub struct SettingsSinkResolver {
    settings_path: PathBuf,
    secrets: Arc<dyn SecretStore>,
    http: HttpContext,
}

impl SettingsSinkResolver {
    /// `settings_path` is usually [`settings::settings_path`].
    pub fn new(settings_path: PathBuf, secrets: Arc<dyn SecretStore>, http: HttpContext) -> Self {
        Self {
            settings_path,
            secrets,
            http,
        }
    }
}

#[async_trait]
impl SinkResolver for SettingsSinkResolver {
    async fn sink_for(&self, id: &DestinationId) -> Result<Arc<dyn Sink>, StageError> {
        // Settings are re-read on every call so edits and switches apply to the next
        // delivery. The file and Credential Manager reads are short, so they run directly
        // in this async fn.
        // A read that fails (a scanner or backup tool holding the file, a replace in
        // progress) is retried on the backoff; only a file that is not JSON needs a fix.
        let s = settings::load(&self.settings_path).map_err(|e| match e {
            settings::SettingsError::Io(_) => {
                StageError::retryable(Stage::Delivery, "settings unreadable")
            }
            settings::SettingsError::Json(_) => config_err("settings are not valid JSON"),
        })?;
        let d = s
            .destinations
            .iter()
            .find(|d| &d.id == id)
            .ok_or_else(|| config_err("destination not found"))?;
        build_sink(&self.http, d, self.secrets.as_ref())
    }
}
