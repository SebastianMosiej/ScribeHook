//! The one place outbound HTTP clients are configured.

use std::fmt;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use reqwest::Client;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_ANY, RegGetValueW};
use windows::core::HSTRING;

use crate::clock::{Clock, SystemClock};
use crate::errors::transport_kind;
use crate::sink::redirect_policy;

/// What every HTTP adapter shares: one client (and connection pool) per redirect policy,
/// configured here only (proxy, timeouts, keepalive), and the clock that signs and reads
/// `Retry-After`. Cheap to clone; clones share the clients. Each request sets its own
/// total timeout.
///
/// A client reads the system proxy when it is built, so the clients are built again when
/// the proxy settings change (a laptop moving between an office with a proxy and home,
/// a VPN setting or clearing one): every request asks for its client, and that looks.
#[derive(Clone)]
pub struct HttpContext {
    clients: Arc<RwLock<Arc<Clients>>>,
    clock: Arc<dyn Clock>,
}

/// The clients built for one set of proxy settings.
struct Clients {
    /// The proxy settings they were built with ([`proxy_settings`]).
    proxy: Vec<u8>,
    /// Never follows a redirect (ElevenLabs, and webhooks by default).
    plain: Option<Client>,
    /// Follows redirects as [`redirect_policy`] allows without a secret header.
    follow: Option<Client>,
    /// Follows redirects as [`redirect_policy`] allows with a secret header.
    follow_with_secret: Option<Client>,
}

impl Clients {
    /// One that cannot be built is reported as a Config error by the adapter that needs it.
    fn build(proxy: Vec<u8>) -> Self {
        Self {
            proxy,
            plain: build(reqwest::redirect::Policy::none(), "plain"),
            follow: build(redirect_policy(true, false), "follow redirects"),
            follow_with_secret: build(redirect_policy(true, true), "follow redirects"),
        }
    }
}

impl HttpContext {
    /// Builds the clients for the proxy settings in force.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clients: Arc::new(RwLock::new(Arc::new(Clients::build(proxy_settings())))),
            clock,
        }
    }

    /// The clients for the proxy settings in force now, built again if those changed.
    fn current(&self) -> Arc<Clients> {
        self.clients_for(proxy_settings())
    }

    /// The clients for `proxy`: the ones held when they were built for it, new ones
    /// otherwise (kept for the next request).
    fn clients_for(&self, proxy: Vec<u8>) -> Arc<Clients> {
        // A poisoned lock still holds usable clients.
        let held = self
            .clients
            .read()
            .map_or_else(|p| p.into_inner().clone(), |c| c.clone());
        if held.proxy == proxy {
            return held;
        }
        // Built under the write lock, checked again: two requests that both saw the
        // change build once, and an older answer never replaces a newer one.
        let mut slot = self.clients.write().unwrap_or_else(|p| p.into_inner());
        if slot.proxy != proxy {
            *slot = Arc::new(Clients::build(proxy));
            // Never the settings themselves: a proxy address may hold a user name or
            // password.
            tracing::info!("proxy settings changed; HTTP clients rebuilt");
        }
        slot.clone()
    }

    /// With the wall clock.
    pub fn system() -> Self {
        Self::new(Arc::new(SystemClock))
    }

    /// The client that follows no redirect.
    pub(crate) fn plain(&self) -> Option<Client> {
        self.current().plain.clone()
    }

    /// The client for a delivery: `follow` redirects or not, `secret_header` when the
    /// request carries a token header (it then never goes to another host).
    pub(crate) fn delivery(&self, follow: bool, secret_header: bool) -> Option<Client> {
        let c = self.current();
        match (follow, secret_header) {
            (false, _) => c.plain.clone(),
            (true, false) => c.follow.clone(),
            (true, true) => c.follow_with_secret.clone(),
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

/// The Windows proxy settings of the user (and the proxy variables of the environment),
/// as one value to compare: what a client reads when it is built. Unreadable values count
/// as absent. A few registry reads; never logged.
fn proxy_settings() -> Vec<u8> {
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    const VALUES: [&str; 4] = [
        "ProxyEnable",
        "ProxyServer",
        "ProxyOverride",
        "AutoConfigURL",
    ];
    const VARS: [&str; 8] = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ];
    let key = HSTRING::from(KEY);
    let mut out = Vec::new();
    for name in VALUES {
        out.extend(registry_value(&key, name));
        out.push(0);
    }
    for var in VARS {
        out.extend(
            std::env::var_os(var)
                .map(|v| v.into_encoded_bytes())
                .unwrap_or_default(),
        );
        out.push(0);
    }
    out
}

/// The raw bytes of value `name` under `key` of the current user; empty when it is
/// missing or unreadable.
fn registry_value(key: &HSTRING, name: &str) -> Vec<u8> {
    let name = HSTRING::from(name);
    let mut size = 0u32;
    // SAFETY: both strings are NUL-terminated and outlive the calls; the buffer is
    // `size` bytes long, as the first call reported, and the second call writes at most
    // that many and stores the count in `size`.
    unsafe {
        let asked = RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            &name,
            RRF_RT_ANY,
            None,
            None,
            Some(&mut size),
        );
        if asked.is_err() || size == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u8; size as usize];
        let read = RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            &name,
            RRF_RT_ANY,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        );
        if read.is_err() {
            return Vec::new();
        }
        buf.truncate(size as usize);
        buf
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clients_are_built_again_only_when_the_proxy_settings_change() {
        let http = HttpContext::system();
        let shared = http.clone();
        let first = http.clients_for(b"office".to_vec());
        assert!(Arc::ptr_eq(&first, &shared.clients_for(b"office".to_vec())));
        let home = shared.clients_for(b"home".to_vec());
        assert!(!Arc::ptr_eq(&first, &home));
        // Every clone sees the new clients.
        assert!(Arc::ptr_eq(&home, &http.clients_for(b"home".to_vec())));
        assert!(home.plain.is_some());
    }
}
