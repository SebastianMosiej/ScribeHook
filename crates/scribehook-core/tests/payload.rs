use chrono::{DateTime, FixedOffset, TimeZone, Utc};
use scribehook_core::destination::{DestinationId, PayloadFormat};
use scribehook_core::jobs::{Job, JobState, Transcript};
use scribehook_core::payload::{
    DISCORD_MAX_CHARS, Payload, SLACK_MAX_CHARS, TEAMS_MAX_TEXT_BYTES, TEST_TEXT, build_payload,
    chat_parts, encode, sign, test_payload,
};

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
        delivered_parts: Default::default(),
        requeued_at_start: false,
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
    let v: serde_json::Value = serde_json::from_slice(&bytes[0]).unwrap();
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
        vec![serde_json::to_vec(&p).unwrap()]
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
    let body = encode(PayloadFormat::ScribeHookV1, &payload()).remove(0);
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

/// `p` with `text`, encoded as `format`, its messages parsed back.
fn chat_all(format: PayloadFormat, text: &str) -> Vec<serde_json::Value> {
    let mut p = payload();
    p.text = text.into();
    encode(format, &p)
        .iter()
        .map(|b| serde_json::from_slice(b).unwrap())
        .collect()
}

/// `p` with `text`, encoded as `format`: its one message, parsed back.
fn chat(format: PayloadFormat, text: &str) -> serde_json::Value {
    let mut all = chat_all(format, text);
    assert_eq!(all.len(), 1, "one message");
    all.remove(0)
}

#[test]
fn discord_gets_the_text_as_content_and_pings_nobody() {
    let v = chat(PayloadFormat::DiscordV1, "Call @everyone at 5 ✓");
    assert_eq!(v["content"], "Call @everyone at 5 ✓");
    assert_eq!(v["allowed_mentions"]["parse"], serde_json::json!([]));
}

#[test]
fn a_note_that_fits_one_discord_message_is_sent_whole() {
    let fits = "ż".repeat(DISCORD_MAX_CHARS);
    assert_eq!(
        chat(PayloadFormat::DiscordV1, &fits)["content"],
        fits.as_str()
    );
}

/// The parts of a split note without their "(k/n) " markers, joined by spaces.
fn joined(parts: &[String]) -> String {
    let n = parts.len();
    parts
        .iter()
        .enumerate()
        .map(|(k, p)| {
            let mark = format!("({}/{n}) ", k + 1);
            p.strip_prefix(&mark)
                .expect("a part starts with its mark")
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn a_long_discord_note_is_split_at_spaces_and_nothing_is_lost() {
    let words: Vec<String> = (0..1500).map(|i| format!("słowo{i}")).collect();
    let text = words.join(" ");
    let parts = chat_parts(PayloadFormat::DiscordV1, &text);
    assert!(parts.len() > 1);
    for p in &parts {
        assert!(p.encode_utf16().count() <= DISCORD_MAX_CHARS);
    }
    assert_eq!(joined(&parts), text);
    let sent = chat_all(PayloadFormat::DiscordV1, &text);
    assert_eq!(sent.len(), parts.len());
    assert_eq!(sent[1]["content"], parts[1].as_str());
    assert_eq!(sent[1]["allowed_mentions"]["parse"], serde_json::json!([]));
}

#[test]
fn discord_counts_utf16_units_and_a_word_without_spaces_is_split_hard() {
    let text = "😀".repeat(DISCORD_MAX_CHARS);
    let parts = chat_parts(PayloadFormat::DiscordV1, &text);
    for p in &parts {
        assert!(p.encode_utf16().count() <= DISCORD_MAX_CHARS);
    }
    let rest: String = parts
        .iter()
        .map(|p| p.split_once(") ").unwrap().1)
        .collect();
    assert_eq!(rest, text);
}

#[test]
fn slack_parts_fit_after_escaping() {
    let text = "<a> & ".repeat(2000);
    let parts = chat_parts(PayloadFormat::SlackV1, &text);
    assert!(parts.len() > 1);
    let sent = chat_all(PayloadFormat::SlackV1, &text);
    for v in &sent {
        assert!(v["text"].as_str().unwrap().chars().count() <= SLACK_MAX_CHARS);
    }
    assert_eq!(joined(&parts), text.trim_end());
}

#[test]
fn a_long_teams_note_is_split_into_cards_of_bounded_size() {
    let text = "Zażółć \"gęślą\" jaźń\n".repeat(2000);
    let sent = chat_all(PayloadFormat::TeamsCardV1, &text);
    assert!(sent.len() > 1);
    for v in &sent {
        let t = &v["attachments"][0]["content"]["body"][0]["text"];
        assert!(serde_json::to_vec(t).unwrap().len() <= TEAMS_MAX_TEXT_BYTES + 2);
    }
}

#[test]
fn the_flat_json_is_never_split() {
    let mut p = payload();
    p.text = "x".repeat(100_000);
    assert_eq!(encode(PayloadFormat::ScribeHookV1, &p).len(), 1);
    assert_eq!(chat_parts(PayloadFormat::ScribeHookV1, &p.text).len(), 1);
}

#[test]
fn slack_gets_the_text_with_its_markup_characters_escaped() {
    let v = chat(PayloadFormat::SlackV1, "Tell <!channel> A&B > C");
    assert_eq!(v["text"], "Tell &lt;!channel&gt; A&amp;B &gt; C");
}

#[test]
fn teams_gets_the_text_in_an_adaptive_card() {
    let v = chat(PayloadFormat::TeamsCardV1, "Notatka ✓");
    assert_eq!(v["type"], "message");
    let card = &v["attachments"][0];
    assert_eq!(
        card["contentType"],
        "application/vnd.microsoft.card.adaptive"
    );
    assert_eq!(card["content"]["type"], "AdaptiveCard");
    assert_eq!(card["content"]["body"][0]["text"], "Notatka ✓");
    assert_eq!(card["content"]["body"][0]["wrap"], true);
}
