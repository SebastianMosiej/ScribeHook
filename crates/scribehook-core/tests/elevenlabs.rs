use std::path::{Path, PathBuf};

use scribehook_core::errors::{ErrorClass, Stage};
use scribehook_core::jobs::UploadMode;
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
    let p = dir.join("audio.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&p, spec).unwrap();
    for s in SAMPLES {
        w.write_sample(s).unwrap();
    }
    w.finalize().unwrap();
    p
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

fn upload(path: PathBuf, mode: UploadMode) -> AudioUpload {
    AudioUpload {
        path,
        mode,
        duration_ms: 1000,
    }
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

async fn run_raw(
    server: &MockServer,
    language: &str,
) -> Result<scribehook_core::jobs::Transcript, scribehook_core::errors::StageError> {
    let dir = tempfile::tempdir().unwrap();
    let wav = write_wav(dir.path(), 16_000);
    client(server, language)
        .transcribe(&upload(wav, UploadMode::RawPcm16k))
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
        .transcribe(&upload(wav, UploadMode::WavFile))
        .await
        .unwrap();
    let reqs = server.received_requests().await.unwrap();
    let body = &reqs[0].body;
    assert!(contains(body, b"other"));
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
        .transcribe(&upload(wav, UploadMode::RawPcm16k))
        .await
        .unwrap_err();
    assert_eq!(e.class, ErrorClass::Content);
    assert_eq!(e.detail, "empty audio");
    assert_eq!(server.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn missing_file_is_content_without_network() {
    let server = MockServer::start().await;
    let e = client(&server, "")
        .transcribe(&upload(
            PathBuf::from("Z:/nope/audio.wav"),
            UploadMode::WavFile,
        ))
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
        .transcribe(&upload(p, UploadMode::RawPcm16k))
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
    let e = c
        .transcribe(&upload(wav, UploadMode::RawPcm16k))
        .await
        .unwrap_err();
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
