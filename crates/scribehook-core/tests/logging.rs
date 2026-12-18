use scribehook_core::jobs::UploadMode;
use scribehook_core::logging::{init_logging, mask_url};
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
    assert_eq!(mask_url("not a url"), "<invalid url>");
    assert_eq!(mask_url(""), "<invalid url>");
    assert_eq!(mask_url("mailto:someone@example.com"), "<invalid url>");
}

#[tokio::test]
async fn log_never_contains_secret() {
    const KEY: &str = "sk-test-0123456789-secret-key";
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let guard = init_logging(&logs);

    // A real 401 through the real transcriber, as the worker would see it.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/speech-to-text"))
        .respond_with(ResponseTemplate::new(401).set_body_string(format!("bad key {KEY}")))
        .mount(&server)
        .await;
    let wav = dir.path().join("audio.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&wav, spec).unwrap();
    for _ in 0..160 {
        w.write_sample(0i16).unwrap();
    }
    w.finalize().unwrap();
    let stt = ElevenLabs::new(ElevenLabsConfig {
        base_url: server.uri(),
        api_key: KEY.into(),
        model_id: "scribe_v1".into(),
        language: String::new(),
        tag_audio_events: false,
    });
    let err = stt
        .transcribe(&AudioUpload {
            path: wav,
            mode: UploadMode::WavFile,
            duration_ms: 10,
        })
        .await
        .unwrap_err();

    tracing::error!(?err, detail = %err.detail, "stage failed");
    tracing::info!(config = ?ElevenLabsConfig {
        base_url: String::new(),
        api_key: KEY.into(),
        model_id: String::new(),
        language: String::new(),
        tag_audio_events: false,
    }, "config loaded");
    drop(guard); // flushes

    let mut text = String::new();
    for entry in std::fs::read_dir(&logs).unwrap() {
        text.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    assert!(
        text.contains("stage failed"),
        "log must not be empty: {text:?}"
    );
    assert!(text.contains("401"));
    assert!(!text.contains(KEY), "API key leaked into the log");
    assert!(!text.contains('\u{1b}'), "log must not contain ANSI");
}
