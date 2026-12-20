mod common;

use std::path::{Path, PathBuf};

use scribehook_core::errors::{ErrorClass, Stage, StageError};
use scribehook_core::jobs::Transcript;
use scribehook_core::settings::TranscriptionSettings;
use scribehook_core::transcribe::elevenlabs::{ElevenLabs, ElevenLabsConfig};
use scribehook_core::transcribe::{AudioUpload, Transcriber};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SAMPLES: [i16; 8] = [
    0x1234, 0x5A5B, -0x2111, 0x7001, 0x0BAD, -0x3C3D, 0x4E4F, 0x2A2B,
];

fn pcm_bytes() -> Vec<u8> {
    SAMPLES.iter().flat_map(|s| s.to_le_bytes()).collect()
}

fn write_wav(dir: &Path, rate: u32) -> PathBuf {
    common::write_wav(dir, rate, &SAMPLES)
}

fn client(server: &MockServer, language: &str) -> ElevenLabs {
    ElevenLabs::new(ElevenLabsConfig {
        base_url: server.uri(),
        api_key: "k".into(),
        model_id: "scribe_v1".into(),
        language: language.into(),
        tag_audio_events: true,
    })
}

/// The rate sent as bare samples, and one sent as the WAV file.
const RAW_RATE: u32 = 16_000;
const WAV_RATE: u32 = 48_000;

fn upload(path: PathBuf, sample_rate: u32) -> AudioUpload {
    AudioUpload {
        path,
        sample_rate,
        duration_ms: 1000,
    }
}

/// Asserts a full multipart text part: `name="X"\r\n\r\nvalue\r\n`.
fn field(body: &[u8], name: &str, value: &str) {
    let needle = format!("name=\"{name}\"\r\n\r\n{value}\r\n");
    assert!(
        contains(body, needle.as_bytes()),
        "missing field {name}={value}"
    );
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

async fn ok_server(body: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/speech-to-text"))
        .and(header("xi-api-key", "k"))
        .respond_with(ResponseTemplate::new(200).set_body_string(body.to_string()))
        .mount(&server)
        .await;
    server
}

async fn status_server(code: u16) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(code).set_body_string("secret echo body"))
        .mount(&server)
        .await;
    server
}

async fn run_raw(server: &MockServer, language: &str) -> Result<Transcript, StageError> {
    let dir = tempfile::tempdir().unwrap();
    let wav = write_wav(dir.path(), 16_000);
    client(server, language)
        .transcribe(&upload(wav, RAW_RATE))
        .await
}

#[tokio::test]
async fn sends_expected_fields_and_header_raw_pcm() {
    let server = ok_server(r#"{"text":"hi"}"#).await;
    run_raw(&server, "pl").await.unwrap();
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    let body = &reqs[0].body;
    assert_eq!(reqs[0].url.path(), "/v1/speech-to-text");
    for needle in [
        "pcm_s16le_16",
        "language_code",
        "none",
        "model_id",
        "tag_audio_events",
        "audio.pcm",
    ] {
        assert!(contains(body, needle.as_bytes()), "missing {needle}");
    }
    field(body, "timestamps_granularity", "none");
    field(body, "file_format", "pcm_s16le_16");
    field(body, "model_id", "scribe_v1");
    field(body, "language_code", "pl");
    assert!(!contains(body, b"RIFF"));
    assert!(contains(body, &pcm_bytes()));
}

#[tokio::test]
async fn wav_mode_sends_whole_file_with_other() {
    let server = ok_server(r#"{"text":"hi"}"#).await;
    let dir = tempfile::tempdir().unwrap();
    let wav = write_wav(dir.path(), 24_000);
    let whole = std::fs::read(&wav).unwrap();
    client(&server, "pl")
        .transcribe(&upload(wav, WAV_RATE))
        .await
        .unwrap();
    let reqs = server.received_requests().await.unwrap();
    let body = &reqs[0].body;
    field(body, "file_format", "other");
    assert!(contains(body, b"audio.wav"));
    assert!(contains(body, b"audio/wav"));
    assert!(contains(body, &whole));
}

#[tokio::test]
async fn empty_language_omits_field() {
    let server = ok_server(r#"{"text":"hi"}"#).await;
    run_raw(&server, "").await.unwrap();
    let reqs = server.received_requests().await.unwrap();
    assert!(!contains(&reqs[0].body, b"language_code"));
}

#[tokio::test]
async fn parses_text_and_language() {
    let server = ok_server(r#"{"text":" Hello ","language_code":"en","extra":1}"#).await;
    let t = run_raw(&server, "").await.unwrap();
    assert_eq!(t.text, " Hello ");
    assert_eq!(t.language.as_deref(), Some("en"));
}

#[tokio::test]
async fn http_401_is_config() {
    let server = status_server(401).await;
    let e = run_raw(&server, "").await.unwrap_err();
    assert_eq!(e.stage, Stage::Transcription);
    assert_eq!(e.class, ErrorClass::Config);
    assert_eq!(e.http_status, Some(401));
    assert!(!e.detail.contains("secret echo"));
}

#[tokio::test]
async fn http_429_is_retryable() {
    let server = status_server(429).await;
    let e = run_raw(&server, "").await.unwrap_err();
    assert_eq!(e.class, ErrorClass::Retryable);
    assert_eq!(e.http_status, Some(429));
    assert_eq!(e.retry_after_secs, None);
}

#[tokio::test]
async fn a_wait_elevenlabs_asks_for_is_kept() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "45"))
        .mount(&server)
        .await;
    let e = run_raw(&server, "").await.unwrap_err();
    assert_eq!(e.retry_after_secs, Some(45));
}

#[tokio::test]
async fn empty_text_is_content_error() {
    let server = ok_server(r#"{"text":"  \n"}"#).await;
    let e = run_raw(&server, "").await.unwrap_err();
    assert_eq!(e.class, ErrorClass::Content);
    assert_eq!(e.detail, "empty transcript");
}

#[tokio::test]
async fn elevenlabs_200_without_text_is_content_error() {
    let server = ok_server(r#"{"language_code":"en"}"#).await;
    let e = run_raw(&server, "").await.unwrap_err();
    assert_eq!(e.class, ErrorClass::Content);
    let server = ok_server("not json").await;
    let e = run_raw(&server, "").await.unwrap_err();
    assert_eq!(e.class, ErrorClass::Content);
    assert_eq!(e.detail, "invalid response");
}

#[tokio::test]
async fn empty_audio_is_content_without_network() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("audio.wav");
    hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap()
    .finalize()
    .unwrap();
    let e = client(&server, "")
        .transcribe(&upload(wav, RAW_RATE))
        .await
        .unwrap_err();
    assert_eq!(e.class, ErrorClass::Content);
    assert_eq!(e.detail, "empty audio");
    assert_eq!(server.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn missing_file_is_content_without_network() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let e = client(&server, "")
        .transcribe(&upload(dir.path().join("missing.wav"), WAV_RATE))
        .await
        .unwrap_err();
    assert_eq!(e.class, ErrorClass::Content);
    assert_eq!(e.detail, "audio file missing");
    assert_eq!(server.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn non_wav_file_is_content() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("audio.wav");
    std::fs::write(&p, b"this is not a wav file at all").unwrap();
    let e = client(&server, "")
        .transcribe(&upload(p, RAW_RATE))
        .await
        .unwrap_err();
    assert_eq!(e.class, ErrorClass::Content);
    assert_eq!(server.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn connect_failure_is_retryable_without_url() {
    let dir = tempfile::tempdir().unwrap();
    let wav = write_wav(dir.path(), 16_000);
    let c = ElevenLabs::new(ElevenLabsConfig {
        base_url: "http://127.0.0.1:1".into(),
        api_key: "k".into(),
        model_id: "m".into(),
        language: String::new(),
        tag_audio_events: false,
    });
    let e = c.transcribe(&upload(wav, RAW_RATE)).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::Retryable);
    assert_eq!(e.http_status, None);
    assert!(!e.detail.contains("127.0.0.1"));
}

#[test]
fn debug_redacts_api_key() {
    let cfg = ElevenLabsConfig {
        base_url: "http://x".into(),
        api_key: "super-secret-key".into(),
        model_id: "m".into(),
        language: String::new(),
        tag_audio_events: false,
    };
    let s = format!("{cfg:?}");
    assert!(!s.contains("super-secret-key"));
    assert!(s.contains("<redacted>"));
    let s = format!("{:?}", ElevenLabs::new(cfg));
    assert!(!s.contains("super-secret-key"));
}

#[tokio::test]
async fn whitespace_language_is_omitted_and_language_is_trimmed() {
    let server = ok_server(r#"{"text":"hi"}"#).await;
    run_raw(&server, "  ").await.unwrap();
    run_raw(&server, " en ").await.unwrap();
    let reqs = server.received_requests().await.unwrap();
    assert!(!contains(&reqs[0].body, b"language_code"));
    field(&reqs[1].body, "language_code", "en");
}

#[tokio::test]
async fn redirect_is_not_followed_and_key_not_forwarded() {
    let b = MockServer::start().await;
    let a = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(302).insert_header(
            "Location",
            format!("{}/v1/speech-to-text", b.uri()).as_str(),
        ))
        .mount(&a)
        .await;
    let e = run_raw(&a, "").await.unwrap_err();
    assert_eq!(e.class, ErrorClass::Config);
    assert_eq!(e.http_status, Some(302));
    assert_eq!(b.received_requests().await.unwrap().len(), 0);
}

#[test]
fn from_settings_maps_fields_and_uses_default_url() {
    let s = TranscriptionSettings {
        language: "de".into(),
        model: "scribe_x".into(),
        tag_audio_events: true,
        ..TranscriptionSettings::default()
    };
    let c = ElevenLabsConfig::from_settings(&s, "key".into());
    assert_eq!(c.language, "de");
    assert_eq!(c.model_id, "scribe_x");
    assert!(c.tag_audio_events);
    assert_eq!(c.api_key, "key");
    assert!(c.base_url.is_empty());
}

#[tokio::test]
async fn an_address_that_is_not_https_fails_every_job_without_sending_the_key() {
    use scribehook_core::http_client::HttpContext;
    use scribehook_core::secrets::{MemoryStore, SecretKey, SecretStore};
    use scribehook_core::transcribe::{build_transcriber, is_usable_base_url};

    let server = ok_server(r#"{"text":"hi"}"#).await;
    let secrets = MemoryStore::default();
    secrets
        .set(&SecretKey::ApiKey(Default::default()), "key")
        .unwrap();
    let t = TranscriptionSettings {
        base_url: server.uri(),
        ..TranscriptionSettings::default()
    };
    assert!(
        !is_usable_base_url(&t.base_url),
        "the mock server is plain http"
    );
    let dir = tempfile::tempdir().unwrap();
    let audio = upload(write_wav(dir.path(), 16_000), 16_000);
    let e = build_transcriber(&t, &secrets, &HttpContext::system())
        .transcribe(&audio)
        .await
        .unwrap_err();
    assert_eq!(e.class, ErrorClass::Config);
    assert_eq!(server.received_requests().await.unwrap().len(), 0);
    assert!(is_usable_base_url(""));
    assert!(is_usable_base_url(" https://api.eu.example/ "));
}
#[tokio::test]
async fn an_empty_key_fails_as_configuration_without_uploading() {
    let server = status_server(401).await;
    let dir = tempfile::tempdir().unwrap();
    let wav = write_wav(dir.path(), 16_000);
    let stt = ElevenLabs::new(ElevenLabsConfig {
        base_url: server.uri(),
        api_key: String::new(),
        model_id: "scribe_v1".into(),
        language: "pl".into(),
        tag_audio_events: false,
    });
    let err = stt.transcribe(&upload(wav, RAW_RATE)).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::Config);
    assert!(server.received_requests().await.unwrap().is_empty());
}
