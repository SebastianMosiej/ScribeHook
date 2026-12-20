//! The one place outbound HTTP clients are configured.

use std::time::Duration;

use reqwest::Client;

use crate::errors::transport_kind;

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

// A delivery's wait must outlast connecting, see `destination::TIMEOUT_SECS_RANGE`.
const _: () = assert!(*crate::destination::TIMEOUT_SECS_RANGE.start() > CONNECT_TIMEOUT.as_secs());

/// Quiet time on a connection before the first keepalive probe.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(60);
/// Time between keepalive probes.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
/// Unanswered probes before the connection counts as dead.
const KEEPALIVE_RETRIES: u32 = 6;

/// Builds a client with a connect timeout and the `redirects` policy
/// ([`reqwest::redirect::Policy::none`] unless a destination asks to follow them, so
/// credentials never follow a redirect by default). `total` adds an overall request
/// timeout. TCP keepalive ends a dead connection (a captive portal, a dropped VPN) about
/// two minutes after it goes quiet, however long the total allows, without cutting a
/// slow upload or a long wait for a server that still answers the probes. On failure
/// logs `what` and returns `None`; callers report a Config error.
pub(crate) fn build(
    total: Option<Duration>,
    redirects: reqwest::redirect::Policy,
    what: &'static str,
) -> Option<Client> {
    let mut b = Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_keepalive(KEEPALIVE_IDLE)
        .tcp_keepalive_interval(KEEPALIVE_INTERVAL)
        .tcp_keepalive_retries(KEEPALIVE_RETRIES)
        .redirect(redirects);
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
