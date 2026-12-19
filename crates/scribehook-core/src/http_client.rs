//! The one place outbound HTTP clients are configured.

use std::time::Duration;

use reqwest::Client;

use crate::errors::transport_kind;

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Builds a client with a connect timeout and redirects disabled (a POST is never turned
/// into a GET and credentials never follow a redirect). `total` adds an overall request
/// timeout; `idle` a limit on a wait for the answer without a byte coming in, which ends
/// a dead connection long before a generous total would. On failure logs `what` and
/// returns `None`; callers report a Config error.
pub(crate) fn build(
    total: Option<Duration>,
    idle: Option<Duration>,
    what: &'static str,
) -> Option<Client> {
    let mut b = Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());
    if let Some(t) = total {
        b = b.timeout(t);
    }
    if let Some(t) = idle {
        b = b.read_timeout(t);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_server_that_never_answers_ends_the_request_after_the_idle_limit() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Takes the request and keeps the connection open without a byte of answer.
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        let client = build(None, Some(Duration::from_millis(300)), "test").unwrap();
        let send = client.post(format!("http://{addr}/")).body("x").send();
        let r = tokio::time::timeout(Duration::from_secs(5), send)
            .await
            .expect("ended by the idle limit, not still waiting");
        assert!(r.is_err());
    }
}
