use std::sync::Arc;

use chrono::DateTime;
use scribehook_core::clock::FakeClock;
use scribehook_core::destination::{
    AuthMode, Destination, DestinationId, DestinationKind, PayloadFormat,
};
use scribehook_core::errors::{ErrorClass, NO_ANSWER_WAIT, Stage, StageError};
use scribehook_core::http_client::HttpContext;
use scribehook_core::jobs::PartsSent;
use scribehook_core::payload::{Payload, encode, sign, test_payload};
use scribehook_core::secrets::{MemoryStore, SecretError, SecretKey, SecretStore};
use scribehook_core::settings::Settings;
use scribehook_core::sink::{
    HttpOptions, HttpSink, SecretSinkResolver, Sink, SinkResolver, build_sink,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn payload() -> Payload {
    test_payload(
        "voice",
        DateTime::parse_from_rfc3339("2026-12-18T10:00:00+01:00").unwrap(),
    )
}

fn id(s: &str) -> DestinationId {
    DestinationId::new(s).unwrap()
}

fn dest(slug: &str, kind: DestinationKind, auth: AuthMode) -> Destination {
    let mut d = Destination::from_preset(id(slug), kind, slug);
    d.auth = auth;
    d
}

fn store(d: &Destination, url: &str, secret: Option<&str>) -> MemoryStore {
    let s = MemoryStore::new();
    s.put(&SecretKey::DestinationUrl(d.id.clone()), url)
        .unwrap();
    if let Some(sec) = secret {
        s.put(&SecretKey::DestinationSecret(d.id.clone()), sec)
            .unwrap();
    }
    s
}

async fn ok_server() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

fn hdr(r: &wiremock::Request, name: &str) -> Option<String> {
    r.headers.get(name).map(|v| v.to_str().unwrap().to_owned())
}

#[tokio::test]
async fn posts_json_with_idempotency_key() {
    let srv = ok_server().await;
    let d = dest("t", DestinationKind::Generic, AuthMode::None);
    let sink = build_sink(&HttpContext::system(), &d, &store(&d, &srv.uri(), None)).unwrap();
    let p = payload();
    sink.deliver(&p).await.unwrap();
    let r = &srv.received_requests().await.unwrap()[0];
    assert_eq!(
        hdr(r, "content-type").unwrap(),
        "application/json; charset=utf-8"
    );
    assert_eq!(hdr(r, "idempotency-key").unwrap(), p.id);
    assert_eq!(r.body, encode(PayloadFormat::ScribeHookV1, &p)[0]);
}

#[tokio::test]
async fn a_split_note_is_sent_in_order_and_a_retry_skips_the_parts_already_sent() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(204))
        .up_to_n_times(2)
        .mount(&srv)
        .await;
    let d = dest("t", DestinationKind::Discord, AuthMode::None);
    let sink = build_sink(&HttpContext::system(), &d, &store(&d, &srv.uri(), None)).unwrap();
    let mut p = payload();
    p.text = "słowo ".repeat(1000);
    let bodies = encode(PayloadFormat::DiscordV1, &p);
    assert_eq!(bodies.len(), 4);

    // The webhook takes two parts, then fails: the count says what arrived.
    let mut sent = PartsSent::default();
    let err = sink.deliver_from(&p, &mut sent).await.unwrap_err();
    assert_eq!(err.http_status, Some(404));
    assert_eq!(sent, PartsSent { sent: 2, of: 4 });

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&srv)
        .await;
    sink.deliver_from(&p, &mut sent).await.unwrap();
    assert_eq!(sent, PartsSent { sent: 4, of: 4 });

    let got = srv.received_requests().await.unwrap();
    let received: Vec<&[u8]> = got.iter().map(|r| r.body.as_slice()).collect();
    // Two accepted, one refused (the third part), then the third and the fourth.
    assert_eq!(got.len(), 5);
    assert_eq!(received[0], bodies[0].as_slice());
    assert_eq!(received[1], bodies[1].as_slice());
    assert_eq!(received[3], bodies[2].as_slice());
    assert_eq!(received[4], bodies[3].as_slice());
    assert_eq!(
        hdr(&got[4], "idempotency-key").unwrap(),
        format!("{}-4", p.id)
    );
}

#[tokio::test]
async fn progress_for_another_count_of_parts_starts_the_note_again() {
    let srv = ok_server().await;
    let d = dest("t", DestinationKind::Discord, AuthMode::None);
    let sink = build_sink(&HttpContext::system(), &d, &store(&d, &srv.uri(), None)).unwrap();
    let mut p = payload();
    p.text = "słowo ".repeat(1000);
    // Saved while the destination took another format, split another way.
    let mut sent = PartsSent { sent: 1, of: 3 };
    sink.deliver_from(&p, &mut sent).await.unwrap();
    assert_eq!(sent, PartsSent { sent: 4, of: 4 });
    assert_eq!(srv.received_requests().await.unwrap().len(), 4);
}

#[tokio::test]
async fn signature_matches_body_at_the_clock_s_time() {
    let srv = ok_server().await;
    let d = dest("t", DestinationKind::Generic, AuthMode::Hmac);
    let at = DateTime::parse_from_rfc3339("2026-12-18T09:00:00Z")
        .unwrap()
        .to_utc();
    let http = HttpContext::new(Arc::new(FakeClock::new(at)));
    let sink = build_sink(&http, &d, &store(&d, &srv.uri(), Some("s3cret"))).unwrap();
    sink.deliver(&payload()).await.unwrap();
    let r = &srv.received_requests().await.unwrap()[0];
    let ts = at.timestamp();
    assert_eq!(hdr(r, "x-scribehook-timestamp").unwrap(), ts.to_string());
    assert_eq!(
        hdr(r, "x-scribehook-signature").unwrap(),
        sign(b"s3cret", ts, &r.body)
    );
}

#[tokio::test]
async fn no_signature_headers_without_secret() {
    for secret in [None, Some("")] {
        let srv = ok_server().await;
        let d = dest("t", DestinationKind::Generic, AuthMode::Hmac);
        let st = store(&d, &srv.uri(), secret);
        let sink = build_sink(&HttpContext::system(), &d, &st).unwrap();
        sink.deliver(&payload()).await.unwrap();
        let r = &srv.received_requests().await.unwrap()[0];
        assert!(r.headers.get("x-scribehook-signature").is_none());
        assert!(r.headers.get("x-scribehook-timestamp").is_none());
    }
    // An empty secret passed straight to the adapter behaves the same.
    let srv = ok_server().await;
    let sink = HttpSink::new(
        srv.uri(),
        PayloadFormat::ScribeHookV1,
        AuthMode::Hmac,
        Some(String::new()),
    );
    sink.deliver(&payload()).await.unwrap();
    let r = &srv.received_requests().await.unwrap()[0];
    assert!(r.headers.get("x-scribehook-signature").is_none());
}

#[tokio::test]
async fn header_token_sent() {
    let srv = ok_server().await;
    let d = dest(
        "t",
        DestinationKind::Generic,
        AuthMode::HeaderToken {
            header: "X-Api-Token".into(),
        },
    );
    let sink = build_sink(
        &HttpContext::system(),
        &d,
        &store(&d, &srv.uri(), Some("tok")),
    )
    .unwrap();
    sink.deliver(&payload()).await.unwrap();
    let r = &srv.received_requests().await.unwrap()[0];
    assert_eq!(hdr(r, "x-api-token").unwrap(), "tok");
    assert!(r.headers.get("x-scribehook-signature").is_none());
}

#[tokio::test]
async fn header_token_invalid_name_is_config() {
    for name in [
        "bad name",
        "",
        "x\n",
        "content-type",
        "Idempotency-Key",
        "HOST",
        "x-scribehook-signature",
        "X-ScribeHook-Timestamp",
        "Content-Length",
    ] {
        let d = dest(
            "t",
            DestinationKind::Generic,
            AuthMode::HeaderToken {
                header: name.into(),
            },
        );
        let e = build_sink(
            &HttpContext::system(),
            &d,
            &store(&d, "http://127.0.0.1:1/", Some("tok")),
        )
        .err()
        .unwrap_or_else(|| panic!("{name:?} accepted"));
        assert_eq!(e.class, ErrorClass::Config, "{name:?}");
        assert_eq!(e.stage, Stage::Delivery);
    }
}

#[test]
fn header_token_missing_secret_is_config() {
    let d = dest(
        "t",
        DestinationKind::Generic,
        AuthMode::HeaderToken {
            header: "X-Token".into(),
        },
    );
    let e = build_sink(
        &HttpContext::system(),
        &d,
        &store(&d, "http://127.0.0.1:1/", None),
    )
    .err()
    .unwrap();
    assert_eq!(e.class, ErrorClass::Config);
}

#[tokio::test]
async fn status_mapping() {
    for (status, want) in [
        (204u16, None),
        (404, Some(ErrorClass::Config)),
        (503, Some(ErrorClass::Retryable)),
        (301, Some(ErrorClass::Config)),
    ] {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(status).set_body_string("secret-body"))
            .mount(&srv)
            .await;
        let d = dest("t", DestinationKind::Generic, AuthMode::None);
        let sink = build_sink(&HttpContext::system(), &d, &store(&d, &srv.uri(), None)).unwrap();
        let r = sink.deliver(&payload()).await;
        match want {
            None => r.unwrap(),
            Some(class) => {
                let e = r.unwrap_err();
                assert_eq!(e.class, class, "{status}");
                assert_eq!(e.stage, Stage::Delivery);
                assert_eq!(e.http_status, Some(status));
                assert!(!e.detail.contains("secret-body"));
                assert!(!e.detail.contains("127.0.0.1"));
            }
        }
    }
}

#[tokio::test]
async fn a_wait_the_destination_asks_for_is_kept() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "300"))
        .mount(&srv)
        .await;
    let d = dest("t", DestinationKind::Generic, AuthMode::None);
    let sink = build_sink(&HttpContext::system(), &d, &store(&d, &srv.uri(), None)).unwrap();
    let e = sink.deliver(&payload()).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::Retryable);
    assert_eq!(e.retry_after_secs, Some(300));
}

#[tokio::test]
async fn a_delivery_with_no_answer_in_time_may_have_arrived_and_waits_long() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(5)))
        .mount(&srv)
        .await;
    let sink = HttpSink::with_options(
        srv.uri(),
        PayloadFormat::ScribeHookV1,
        AuthMode::None,
        None,
        HttpOptions {
            timeout: std::time::Duration::from_millis(300),
            follow_redirects: false,
        },
        &HttpContext::system(),
    );
    let e = sink.deliver(&payload()).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::Retryable);
    assert!(e.may_have_arrived());
    assert_eq!(e.retry_after(), Some(NO_ANSWER_WAIT));
    assert_eq!(
        srv.received_requests().await.unwrap().len(),
        1,
        "it was sent"
    );
}

#[tokio::test]
async fn a_delivery_that_cannot_connect_has_not_arrived() {
    let d = dest("t", DestinationKind::Generic, AuthMode::None);
    // Nothing listens on port 9 (discard) here: the connection is refused.
    let sink = build_sink(
        &HttpContext::system(),
        &d,
        &store(&d, "http://127.0.0.1:9/", None),
    )
    .unwrap();
    let e = sink.deliver(&payload()).await.unwrap_err();
    assert!(!e.may_have_arrived());
}

/// A webhook at `srv` that redirects (`status`) to `to`.
async fn redirecting(status: u16, to: &str) -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(status).insert_header("location", to))
        .mount(&srv)
        .await;
    srv
}

/// A destination at `url` that follows redirects.
async fn deliver_following(
    auth: AuthMode,
    url: &str,
    secret: Option<&str>,
) -> Result<(), StageError> {
    let mut d = dest("t", DestinationKind::Generic, auth);
    d.follow_redirects = true;
    let sink = build_sink(&HttpContext::system(), &d, &store(&d, url, secret)).unwrap();
    sink.deliver(&payload()).await
}

#[tokio::test]
async fn a_destination_that_follows_redirects_is_delivered_after_one() {
    let target = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&target)
        .await;
    // The answer of a Google Apps Script web app: 302 to another host.
    let other_host = target.uri().replace("127.0.0.1", "localhost");
    let srv = redirecting(302, &other_host).await;
    deliver_following(AuthMode::None, &srv.uri(), None)
        .await
        .unwrap();
    let got = target.received_requests().await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(
        got[0].method.as_str(),
        "GET",
        "the note is not posted again"
    );
}

#[tokio::test]
async fn a_token_never_follows_a_redirect_to_another_host() {
    let target = ok_server().await;
    let other_host = target.uri().replace("127.0.0.1", "localhost");
    let srv = redirecting(302, &other_host).await;
    let token = AuthMode::HeaderToken {
        header: "x-token".into(),
    };
    let e = deliver_following(token, &srv.uri(), Some("tok"))
        .await
        .unwrap_err();
    assert_eq!(e.class, ErrorClass::Config);
    assert_eq!(target.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn the_note_is_never_posted_again_to_another_host() {
    let target = ok_server().await;
    let other_host = target.uri().replace("127.0.0.1", "localhost");
    let srv = redirecting(307, &other_host).await;
    let e = deliver_following(AuthMode::None, &srv.uri(), None)
        .await
        .unwrap_err();
    assert_eq!(e.http_status, Some(307));
    assert_eq!(target.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn a_same_host_redirect_that_would_drop_the_note_is_not_followed() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "/hook/"))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&srv)
        .await;
    let e = deliver_following(AuthMode::None, &srv.uri(), None)
        .await
        .unwrap_err();
    assert_eq!(e.class, ErrorClass::Config);
    let gets = srv.received_requests().await.unwrap();
    assert!(
        gets.iter().all(|r| r.method.as_str() == "POST"),
        "never re-asked as GET"
    );
}

#[tokio::test]
async fn a_same_host_redirect_that_posts_the_note_again_is_followed() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(ResponseTemplate::new(308).insert_header("location", "/hook/"))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/hook/"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&srv)
        .await;
    deliver_following(AuthMode::None, &srv.uri(), None)
        .await
        .unwrap();
    let got = srv.received_requests().await.unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[1].url.path(), "/hook/");
    assert_eq!(got[1].body, got[0].body, "the note itself arrived");
}

#[tokio::test]
async fn redirect_is_not_followed() {
    let target = ok_server().await;
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", target.uri()))
        .mount(&srv)
        .await;
    let d = dest("t", DestinationKind::Generic, AuthMode::None);
    let sink = build_sink(&HttpContext::system(), &d, &store(&d, &srv.uri(), None)).unwrap();
    let e = sink.deliver(&payload()).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::Config);
    assert_eq!(target.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn connect_failure_is_retryable_and_leaks_nothing() {
    let d = dest("t", DestinationKind::Generic, AuthMode::None);
    let url = "http://127.0.0.1:1/hook/TOKEN123";
    let sink = build_sink(&HttpContext::system(), &d, &store(&d, url, None)).unwrap();
    let e = sink.deliver(&payload()).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::Retryable);
    assert!(!e.detail.contains("TOKEN123"));
    assert!(!e.detail.contains("127.0.0.1"));
}

#[test]
fn factory_empty_url_is_config() {
    let d = dest("t", DestinationKind::Generic, AuthMode::None);
    let e = build_sink(&HttpContext::system(), &d, &store(&d, "", None))
        .err()
        .unwrap();
    assert_eq!(e.class, ErrorClass::Config);
}

#[tokio::test]
async fn header_token_invalid_value_is_config() {
    let srv = ok_server().await;
    let d = dest(
        "t",
        DestinationKind::Generic,
        AuthMode::HeaderToken {
            header: "X-Token".into(),
        },
    );
    let st = store(&d, &srv.uri(), Some("tok\nX-Evil: 1"));
    let e = build_sink(&HttpContext::system(), &d, &st).err().unwrap();
    assert_eq!(e.class, ErrorClass::Config);
    assert_eq!(srv.received_requests().await.unwrap().len(), 0);
}

#[test]
fn factory_missing_url_is_config() {
    let d = dest("t", DestinationKind::Generic, AuthMode::None);
    let e = build_sink(&HttpContext::system(), &d, &MemoryStore::new())
        .err()
        .unwrap();
    assert_eq!(e.class, ErrorClass::Config);
    assert_eq!(e.stage, Stage::Delivery);
}

#[test]
fn non_http_scheme_is_config() {
    let d = dest("t", DestinationKind::Generic, AuthMode::None);
    for url in [
        "ftp://example.com/x",
        "file:///c:/x",
        "not a url",
        "javascript:alert(1)",
    ] {
        let e = build_sink(&HttpContext::system(), &d, &store(&d, url, None))
            .err()
            .unwrap();
        assert_eq!(e.class, ErrorClass::Config, "{url}");
        assert!(!e.detail.contains("example.com"));
    }
}

struct BrokenStore;
impl SecretStore for BrokenStore {
    fn get(&self, _: &SecretKey) -> Result<Option<String>, SecretError> {
        Err(SecretError::Store("boom"))
    }
    fn put(&self, _: &SecretKey, _: &str) -> Result<(), SecretError> {
        Ok(())
    }
    fn delete(&self, _: &SecretKey) -> Result<(), SecretError> {
        Ok(())
    }
}

#[test]
fn store_error_is_config() {
    let d = dest("t", DestinationKind::Generic, AuthMode::None);
    let e = build_sink(&HttpContext::system(), &d, &BrokenStore)
        .err()
        .unwrap();
    assert_eq!(e.class, ErrorClass::Config);
}

#[test]
fn debug_hides_url_path_and_secret() {
    let sink = HttpSink::new(
        "https://hook.example.com/path/TOKEN123?k=QUERYSECRET".into(),
        PayloadFormat::ScribeHookV1,
        AuthMode::Hmac,
        Some("HMACSECRET".into()),
    );
    let s = format!("{sink:?}");
    assert!(s.contains("hook.example.com"));
    for bad in ["TOKEN123", "QUERYSECRET", "HMACSECRET", "/path"] {
        assert!(!s.contains(bad), "{bad} leaked: {s}");
    }
    let hdr = HttpSink::new(
        "https://h.example.com/x".into(),
        PayloadFormat::ScribeHookV1,
        AuthMode::HeaderToken {
            header: "X-T".into(),
        },
        Some("TOKVALUE".into()),
    );
    assert!(!format!("{hdr:?}").contains("TOKVALUE"));
}

#[tokio::test]
async fn make_and_zapier_presets_send_identical_body() {
    let (a, b) = (ok_server().await, ok_server().await);
    let make = Destination::from_preset(id("mk"), DestinationKind::Make, "Make");
    let zap = Destination::from_preset(id("zp"), DestinationKind::Zapier, "Zapier");
    let st = store(&make, &a.uri(), None);
    st.put(&SecretKey::DestinationUrl(zap.id.clone()), &b.uri())
        .unwrap();
    let p = payload();
    build_sink(&HttpContext::system(), &make, &st)
        .unwrap()
        .deliver(&p)
        .await
        .unwrap();
    build_sink(&HttpContext::system(), &zap, &st)
        .unwrap()
        .deliver(&p)
        .await
        .unwrap();
    let ra = &a.received_requests().await.unwrap()[0];
    let rb = &b.received_requests().await.unwrap()[0];
    assert_eq!(ra.body, rb.body);
}

fn resolver_fixture(srv_uri: &str) -> (Settings, Arc<MemoryStore>, Destination) {
    let d = dest("hook", DestinationKind::Generic, AuthMode::None);
    let s = Settings {
        destinations: vec![d.clone()],
        active_destination: d.id.clone(),
        ..Settings::default()
    };
    let st = Arc::new(store(&d, srv_uri, None));
    (s, st, d)
}

#[tokio::test]
async fn resolver_builds_the_sink_from_the_settings_it_is_given() {
    let srv = ok_server().await;
    let (mut s, st, d) = resolver_fixture(&srv.uri());
    let r = SecretSinkResolver::new(st, HttpContext::system());
    r.sink_for(&s, &d.id)
        .await
        .unwrap()
        .deliver(&payload())
        .await
        .unwrap();
    assert_eq!(srv.received_requests().await.unwrap().len(), 1);
    // Settings without the destination: the next call cannot find it.
    s.destinations.clear();
    let e = r.sink_for(&s, &d.id).await.err().unwrap();
    assert_eq!(e.class, ErrorClass::Config);
}

#[tokio::test]
async fn resolver_unknown_destination_is_config() {
    let (s, st, _d) = resolver_fixture("http://127.0.0.1:1/");
    let r = SecretSinkResolver::new(st, HttpContext::system());
    let e = r.sink_for(&s, &id("nope")).await.err().unwrap();
    assert_eq!(e.class, ErrorClass::Config);
    assert_eq!(e.stage, Stage::Delivery);
}
