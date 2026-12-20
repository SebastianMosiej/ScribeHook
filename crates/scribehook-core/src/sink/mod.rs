//! Delivery destinations: one HTTP adapter, one factory, one resolver.

use std::sync::Arc;

use async_trait::async_trait;

use crate::destination::{AuthMode, Destination, DestinationId, DestinationKind};
use crate::errors::StageError;
use crate::http_client::HttpContext;
use crate::jobs::PartsSent;
use chrono::{DateTime, FixedOffset};

use crate::payload::{Payload, test_payload};
use crate::secrets::{SecretKey, SecretStore};
use crate::settings::Settings;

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
    /// Sends the messages of `p` (one, unless a chat format splits a long note) in order,
    /// skipping those `progress` says an earlier attempt delivered, unless `p` now has a
    /// different count of parts. `progress` counts every message accepted, also when a
    /// later one fails, so a retry never posts a part twice.
    async fn deliver_from(&self, p: &Payload, progress: &mut PartsSent) -> Result<(), StageError>;

    /// Sends all of `p`.
    async fn deliver(&self, p: &Payload) -> Result<(), StageError> {
        self.deliver_from(p, &mut PartsSent::default()).await
    }
}

/// Looks up the sink for a job's snapshotted destination.
#[async_trait]
pub trait SinkResolver: Send + Sync {
    /// The sink of destination `id` as `settings` (the ones in force) describe it. An
    /// unknown destination is a `Config` error.
    async fn sink_for(
        &self,
        settings: &Settings,
        id: &DestinationId,
    ) -> Result<Arc<dyn Sink>, StageError>;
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

/// Resolves sinks from the settings in force (the worker's, replaced on each save) and
/// the secret store, so a saved edit or switch applies to the next delivery and a file
/// edited outside the app does not until it is loaded.
pub struct SecretSinkResolver {
    secrets: Arc<dyn SecretStore>,
    http: HttpContext,
}

impl SecretSinkResolver {
    pub fn new(secrets: Arc<dyn SecretStore>, http: HttpContext) -> Self {
        Self { secrets, http }
    }
}

#[async_trait]
impl SinkResolver for SecretSinkResolver {
    async fn sink_for(
        &self,
        settings: &Settings,
        id: &DestinationId,
    ) -> Result<Arc<dyn Sink>, StageError> {
        // The Credential Manager reads are short, so they run directly in this async fn.
        let d = settings
            .destinations
            .iter()
            .find(|d| &d.id == id)
            .ok_or_else(|| config_err("destination not found"))?;
        build_sink(&self.http, d, self.secrets.as_ref())
    }
}
