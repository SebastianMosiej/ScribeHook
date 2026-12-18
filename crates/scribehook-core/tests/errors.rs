use scribehook_core::errors::{
    ErrorClass, UNREPAIRABLE_RECORDING, classify_io, classify_transport,
};
use std::io::ErrorKind;
use std::net::TcpListener;
use std::time::Duration;

#[tokio::test]
async fn connect_refused_is_retryable() {
    let e = reqwest::Client::new()
        .post("http://127.0.0.1:1/")
        .send()
        .await
        .unwrap_err();
    assert_eq!(classify_transport(&e), ErrorClass::Retryable);
}

#[tokio::test]
async fn timeout_is_retryable() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    // Listener never answers; the OS backlog accepts the connection.
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(200))
        .build()
        .unwrap();
    let e = client
        .post(format!("http://{addr}/"))
        .send()
        .await
        .unwrap_err();
    assert!(e.is_timeout());
    assert_eq!(classify_transport(&e), ErrorClass::Retryable);
    drop(listener);
}

#[tokio::test]
async fn invalid_url_is_config() {
    let e = reqwest::Client::new()
        .post("not a url")
        .send()
        .await
        .unwrap_err();
    assert!(e.is_builder());
    assert_eq!(classify_transport(&e), ErrorClass::Config);
}

#[test]
fn io_table() {
    for (kind, class) in [
        (ErrorKind::NotFound, ErrorClass::Content),
        (ErrorKind::InvalidData, ErrorClass::Content),
        (ErrorKind::PermissionDenied, ErrorClass::Retryable),
        (ErrorKind::Interrupted, ErrorClass::Retryable),
        (ErrorKind::Other, ErrorClass::Retryable),
    ] {
        assert_eq!(classify_io(kind), class, "{kind:?}");
    }
    assert_eq!(UNREPAIRABLE_RECORDING, ErrorClass::Content);
}
