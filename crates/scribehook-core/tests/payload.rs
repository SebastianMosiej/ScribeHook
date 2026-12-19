use chrono::{DateTime, FixedOffset, TimeZone, Utc};
use scribehook_core::destination::{DestinationId, PayloadFormat};
use scribehook_core::jobs::{Job, JobState, Transcript, UploadMode};
use scribehook_core::payload::{Payload, TEST_TEXT, build_payload, encode, sign, test_payload};

fn local(s: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(s).unwrap()
}

fn job(text: &str, duration_ms: u64, transcript: bool) -> Job {
    Job {
        id: uuid::Uuid::now_v7(),
        state: JobState::Transcribed,
        created_at: Utc.with_ymd_and_hms(2026, 12, 18, 9, 0, 0).unwrap(),
        recorded_at_local: local("2026-12-18T10:00:00+01:00"),
        duration_ms,
        sample_rate: 16_000,
        upload_mode: UploadMode::RawPcm16k,
        device_name: "mic".into(),
        attempts: 0,
        first_failure_at: None,
        stage_failed_at: None,
        late_failures: 0,
        next_attempt_at: None,
        failure: None,
        last_error: None,
        transcript: transcript.then(|| Transcript {
            text: text.into(),
            language: Some("pol".into()),
        }),
        delivered_at: None,
        destination_id: DestinationId::new("default").unwrap(),
    }
}

fn payload() -> Payload {
    build_payload(&job("hello", 12_999, true), "voice")
}

#[test]
fn field_order_and_formats() {
    let j = job("hello", 12_999, true);
    let p = build_payload(&j, "voice");
    assert_eq!(p.timestamp, "2026-12-18 10:00:00");
    assert_eq!(p.recorded_at, "2026-12-18T10:00:00+01:00");
    assert_eq!(p.duration_sec, 12);
    assert_eq!(p.id, j.id.to_string());
    assert_eq!(p.schema_version, 1);
    assert_eq!(p.language.as_deref(), Some("pol"));
    assert_eq!(p.app_version, env!("CARGO_PKG_VERSION"));
    let s = serde_json::to_string(&p).unwrap();
    assert!(s.starts_with("{\"text\":"));
    let keys = [
        "text",
        "timestamp",
        "duration_sec",
        "source",
        "id",
        "schema_version",
        "recorded_at",
        "language",
        "app_version",
    ];
    let mut last = 0;
    for k in keys {
        let pos = s
            .find(&format!("\"{k}\":"))
            .unwrap_or_else(|| panic!("{k}"));
        assert!(pos >= last, "{k} out of order");
        last = pos;
    }
}

#[test]
fn payload_roundtrips_polish_and_emoji() {
    let text = "Zażółć \"cyt\" \\ ą😀\nlinia2";
    let p = build_payload(&job(text, 1000, true), "voice");
    let bytes = encode(PayloadFormat::ScribeHookV1, &p);
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["text"], text);
}

#[test]
fn test_flag_omitted_when_none() {
    let mut p = payload();
    assert!(!serde_json::to_string(&p).unwrap().contains("\"test\""));
    p.test = Some(true);
    assert!(serde_json::to_string(&p).unwrap().contains("\"test\":true"));
}

#[test]
fn language_serialized_as_null_when_unknown() {
    let mut p = payload();
    p.language = None;
    assert!(
        serde_json::to_string(&p)
            .unwrap()
            .contains("\"language\":null")
    );
}

#[test]
fn missing_transcript_gives_empty_text() {
    let p = build_payload(&job("", 1000, false), "voice");
    assert_eq!(p.text, "");
    assert_eq!(p.language, None);
}

#[test]
fn encode_v1_equals_serde_json() {
    let p = payload();
    assert_eq!(
        encode(PayloadFormat::ScribeHookV1, &p),
        serde_json::to_vec(&p).unwrap()
    );
}

#[test]
fn hmac_vector() {
    assert_eq!(
        sign(
            b"test-secret",
            1766052000,
            "{\"text\":\"Zażółć\"}".as_bytes()
        ),
        "sha256=e022f45b8b5dd13efcc4d96b0ac53a97dca12c077424965f76db87eb5006ee4b"
    );
}

#[test]
fn sign_matches_encoded_body() {
    let body = encode(PayloadFormat::ScribeHookV1, &payload());
    let sig = sign(b"k", 1, &body);
    assert_eq!(sig, sign(b"k", 1, &body));
    let mut tampered = body.clone();
    tampered[2] ^= 1;
    assert_ne!(sig, sign(b"k", 1, &tampered));
}

#[test]
fn test_payload_has_test_flag_and_fresh_id() {
    let now = local("2026-12-18T10:00:00+01:00");
    let a = test_payload("cli", now);
    let b = test_payload("cli", now);
    assert_eq!(a.test, Some(true));
    assert_eq!(a.source, "cli");
    assert_eq!(a.duration_sec, 0);
    assert_eq!(a.language, None);
    assert_eq!(a.text, TEST_TEXT);
    assert_eq!(a.timestamp, "2026-12-18 10:00:00");
    assert_eq!(a.recorded_at, "2026-12-18T10:00:00+01:00");
    assert_ne!(a.id, b.id);
    let id = uuid::Uuid::parse_str(&a.id).unwrap();
    assert_eq!(id.get_version_num(), 7);
    assert!(serde_json::to_string(&a).unwrap().contains("\"test\":true"));
}
