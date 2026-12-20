//! The one place outbound HTTP clients are configured.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Client;

use crate::clock::{Clock, SystemClock};
use crate::errors::transport_kind;
use crate::sink::redirect_policy;

/// What every HTTP adapter shares: one client (and connection pool) per redirect policy,
/// configured here only (proxy, timeouts, keepalive), and the clock that signs and reads
/// `Retry-After`. Cheap to clone. Each request sets its own total timeout.
#[derive(Clone)]
pub struct HttpContext {
    /// Never follows a redirect (ElevenLabs, and webhooks by default).
    plain: Option<Client>,
    /// Follows redirects as [`redirect_policy`] allows without a secret header.
    follow: Option<Client>,
    /// Follows redirects as [`redirect_policy`] allows with a secret header.
    follow_with_secret: Option<Client>,
    clock: Arc<dyn Clock>,
}

impl HttpContext {
    /// Builds the clients; one that cannot be built is reported as a Config error by the
    /// adapter that needs it.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            plain: build(reqwest::redirect::Policy::none(), "plain"),
            follow: build(redirect_policy(true, false), "follow redirects"),
            follow_with_secret: build(redirect_policy(true, true), "follow redirects"),
            clock,
        }
    }

    /// With the wall clock.
    pub fn system() -> Self {
        Self::new(Arc::new(SystemClock))
    }

    /// The client that follows no redirect.
    pub(crate) fn plain(&self) -> Option<Client> {
        self.plain.clone()
    }

    /// The client for a delivery: `follow` redirects or not, `secret_header` when the
    /// request carries a token header (it then never goes to another host).
    pub(crate) fn delivery(&self, follow: bool, secret_header: bool) -> Option<Client> {
        match (follow, secret_header) {
            (false, _) => self.plain.clone(),
            (true, false) => self.follow.clone(),
            (true, true) => self.follow_with_secret.clone(),
        }
    }

    /// The clock requests are signed with and `Retry-After` dates are read against.
    pub(crate) fn clock(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }
}

impl fmt::Debug for HttpContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpContext").finish_non_exhaustive()
    }
}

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
/// credentials never follow a redirect by default). Each request sets its total timeout.
/// TCP keepalive ends a dead connection (a captive portal, a dropped VPN) about two
/// minutes after it goes quiet, however long the total allows, without cutting a slow
/// upload or a long wait for a server that still answers the probes. On failure logs
/// `what` and returns `None`; callers report a Config error.
fn build(redirects: reqwest::redirect::Policy, what: &'static str) -> Option<Client> {
    let b = Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_keepalive(KEEPALIVE_IDLE)
        .tcp_keepalive_interval(KEEPALIVE_INTERVAL)
        .tcp_keepalive_retries(KEEPALIVE_RETRIES)
        .redirect(redirects);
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
