//! The one place outbound HTTP clients are configured.

use std::time::Duration;

use reqwest::Client;

use crate::errors::transport_kind;

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Builds a client with a connect timeout and redirects disabled (a POST is never turned
/// into a GET and credentials never follow a redirect). `total` adds an overall request
/// timeout. On failure logs `what` and returns `None`; callers report a Config error.
pub(crate) fn build(total: Option<Duration>, what: &'static str) -> Option<Client> {
    let mut b = Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());
    if let Some(t) = total {
        b = b.timeout(t);
    }
    match b.build() {
        Ok(c) => Some(c),
        Err(e) => {
            tracing::error!(
                what,
                kind = transport_kind(&e),
                "failed to build HTTP client"
            );
            None
        }
    }
}
