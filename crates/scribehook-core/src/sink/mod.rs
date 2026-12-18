//! Delivery destinations: one HTTP adapter, one factory, one resolver.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;

use crate::destination::{AuthMode, Destination, DestinationId, DestinationKind};
use crate::errors::StageError;
use crate::payload::Payload;
use crate::secrets::{SecretKey, SecretStore};
use crate::settings;

mod http;

pub use http::HttpSink;
use http::{config_err, token_header_name};

/// A place a finished transcript is delivered to. Errors are classified for the retry
/// policy and never contain the URL, secrets, response bodies or transcript text.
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
/// Credential Manager secrets. Failures are `Config` errors; none include the URL.
pub fn build_sink(d: &Destination, secrets: &dyn SecretStore) -> Result<Arc<dyn Sink>, StageError> {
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

    let secret = secrets
        .get(&SecretKey::DestinationSecret(d.id.clone()))
        .map_err(unavailable)?
        .filter(|s| !s.is_empty());
    // A token header needs a legal name and a token; checked here so nothing is sent.
    if let AuthMode::HeaderToken { header } = &d.auth {
        token_header_name(header)?;
        if secret.is_none() {
            return Err(config_err("auth token missing"));
        }
    }

    match d.kind {
        // Every kind posts the encoded payload over HTTP in v1. A platform that needs a
        // different adapter adds its own arm here.
        DestinationKind::Generic
        | DestinationKind::Make
        | DestinationKind::Zapier
        | DestinationKind::N8n => Ok(Arc::new(HttpSink::new(
            url,
            d.payload_format,
            d.auth.clone(),
            secret,
        ))),
    }
}

/// Resolves sinks from the current settings file and the secret store.
pub struct SettingsSinkResolver {
    settings_path: PathBuf,
    secrets: Arc<dyn SecretStore>,
}

impl SettingsSinkResolver {
    pub fn new(settings_path: PathBuf, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            settings_path,
            secrets,
        }
    }
}

#[async_trait]
impl SinkResolver for SettingsSinkResolver {
    async fn sink_for(&self, id: &DestinationId) -> Result<Arc<dyn Sink>, StageError> {
        // Settings are re-read on every call so edits and switches apply to the next
        // delivery. The file and Credential Manager reads are short, so they run directly
        // in this async fn.
        let s =
            settings::load(&self.settings_path).map_err(|_| config_err("settings unreadable"))?;
        let d = s
            .destinations
            .iter()
            .find(|d| &d.id == id)
            .ok_or_else(|| config_err("destination not found"))?;
        build_sink(d, self.secrets.as_ref())
    }
}
