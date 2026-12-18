mod common;

use scribehook_core::jobs::UploadMode;
use scribehook_core::logging::{default_filter, init_logging, init_logging_with, mask_url};
use scribehook_core::transcribe::elevenlabs::{ElevenLabs, ElevenLabsConfig};
use scribehook_core::transcribe::{AudioUpload, Transcriber};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
fn mask_url_keeps_scheme_and_host_only() {
    assert_eq!(
        mask_url("https://hook.eu2.make.com/abc?x=1"),
        "https://hook.eu2.make.com/…"
    );
    assert_eq!(
        mask_url("http://127.0.0.1:8080/secret-token"),
        "http://127.0.0.1:8080/…"
    );
    assert_eq!(
        mask_url("https://example.com:443/x"),
        "https://example.com/…"
    );
    assert_eq!(
        mask_url("https://user:pass@example.com/x"),
        "https://example.com/…"
    );
    assert_eq!(mask_url("http://[::1]:8080/x"), "http://[::1]:8080/…");
    assert_eq!(
        mask_url("https://example.com/x#frag"),
        "https://example.com/…"
    );
    assert_eq!(mask_url("not a url"), "<invalid url>");
    assert_eq!(mask_url(""), "<invalid url>");
    assert_eq!(mask_url("mailto:someone@example.com"), "<invalid url>");
}

#[tokio::test]
async fn log_never_contains_secret() {
    const KEY: &str = "sk-test-0123456789-secret-key";
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let guard = init_logging_with(&logs, default_filter()).unwrap();

    // A real 401 through the real transcriber, as the worker would see it.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/speech-to-text"))
        .respond_with(ResponseTemplate::new(401).set_body_string(format!("bad key {KEY}")))
        .mount(&server)
        .await;
    let wav = common::write_wav(dir.path(), 16_000, &[0; 160]);
    let cfg = ElevenLabsConfig {
        base_url: server.uri(),
        api_key: KEY.into(),
        model_id: "scribe_v1".into(),
        language: String::new(),
        tag_audio_events: false,
    };
    let stt = ElevenLabs::new(cfg.clone());
    let err = stt
        .transcribe(&AudioUpload {
            path: wav,
            mode: UploadMode::WavFile,
            duration_ms: 10,
        })
        .await
        .unwrap_err();

    tracing::error!(?err, detail = %err.detail, "stage failed");
    tracing::warn!(config = ?cfg, "config debug marker");
    drop(guard); // flushes

    let mut text = String::new();
    for entry in std::fs::read_dir(&logs).unwrap() {
        text.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    assert!(text.contains("stage failed"), "log: {text:?}");
    assert!(text.contains("HTTP 401 from ElevenLabs"), "log: {text:?}");
    assert!(text.contains("config debug marker"), "log: {text:?}");
    assert!(text.contains("<redacted>"), "log: {text:?}");
    assert!(!text.contains(KEY), "API key leaked into the log");
    assert!(!text.contains('\u{1b}'), "log must not contain ANSI");
}

#[test]
fn init_logging_reports_an_unusable_directory() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a-file");
    std::fs::write(&file, b"x").unwrap();
    assert!(init_logging(&file.join("logs")).is_err());
}
