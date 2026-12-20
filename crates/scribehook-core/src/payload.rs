//! The webhook body and its HMAC signature (spec §6.4).

use crate::destination::PayloadFormat;
use crate::jobs::Job;
use chrono::{DateTime, FixedOffset, SecondsFormat};
use hmac::{Hmac, KeyInit, Mac};
use serde::Serialize;
use sha2::Sha256;
use std::fmt::Write;

/// Value of `schema_version` in every payload produced by this build.
pub const SCHEMA_VERSION: u32 = 1;

/// The longest Discord message, in characters; a longer note is cut there.
pub const DISCORD_MAX_CHARS: usize = 2000;
/// Ends a note cut to fit a chat message.
const CUT_MARK: char = '…';

/// Webhook body. Field order is the wire order; the first four keys match the prototype.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Payload {
    pub text: String,
    /// Local time, `YYYY-MM-DD HH:MM:SS`.
    pub timestamp: String,
    pub duration_sec: u64,
    pub source: String,
    /// Hyphenated lowercase UUID v7 of the job.
    pub id: String,
    pub schema_version: u32,
    /// RFC 3339 with the local offset (`+01:00`, never `Z`).
    pub recorded_at: String,
    /// Always serialized; `null` when unknown.
    pub language: Option<String>,
    pub app_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test: Option<bool>,
}

/// Builds the payload for a job in the `Transcribed` state.
///
/// Precondition: `job.transcript` is `Some`. If it is `None`, `text` is empty and
/// `language` is `None` rather than panicking.
pub fn build_payload(job: &Job, source: &str) -> Payload {
    let (text, language) = match &job.transcript {
        Some(t) => (t.text.clone(), t.language.clone()),
        None => (String::new(), None),
    };
    Payload {
        text,
        timestamp: job
            .recorded_at_local
            .format("%Y-%m-%d %H:%M:%S")
            .to_string(),
        duration_sec: job.duration_ms / 1000,
        source: source.to_owned(),
        id: job.id.to_string(),
        schema_version: SCHEMA_VERSION,
        recorded_at: job
            .recorded_at_local
            .to_rfc3339_opts(SecondsFormat::Secs, false),
        language,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        test: None,
    }
}

/// Body text of the test payload.
pub const TEST_TEXT: &str = "ScribeHook test message";

/// THE test-payload builder (`destinations test`, the Test button): a fresh id, fixed
/// placeholder text, `test: true`.
pub fn test_payload(source: &str, now: DateTime<FixedOffset>) -> Payload {
    Payload {
        text: TEST_TEXT.to_owned(),
        timestamp: now.format("%Y-%m-%d %H:%M:%S").to_string(),
        duration_sec: 0,
        source: source.to_owned(),
        id: uuid::Uuid::now_v7().to_string(),
        schema_version: SCHEMA_VERSION,
        recorded_at: now.to_rfc3339_opts(SecondsFormat::Secs, false),
        language: None,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        test: Some(true),
    }
}

/// `sha256=<lowercase hex>` of `HMAC_SHA256(secret, "{unix_ts}." + body)`.
pub fn sign(secret: &[u8], unix_ts: i64, body: &[u8]) -> String {
    // HMAC accepts keys of any length, so this cannot fail.
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(unix_ts.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    let digest = mac.finalize().into_bytes();
    let mut out = String::with_capacity("sha256=".len() + digest.len() * 2);
    out.push_str("sha256=");
    for b in digest {
        write!(out, "{b:02x}").expect("writing to a String cannot fail");
    }
    out
}

/// The request body bytes for a destination's payload format. The one place that
/// matches on [`PayloadFormat`].
pub fn encode(format: PayloadFormat, p: &Payload) -> Vec<u8> {
    let body = match format {
        // Serializing this struct (plain strings and numbers) cannot fail.
        PayloadFormat::ScribeHookV1 => {
            return serde_json::to_vec(p).expect("Payload serialization cannot fail");
        }
        // Mentions are off: a spoken "@everyone" must not ping a whole server.
        PayloadFormat::DiscordV1 => serde_json::json!({
            "content": cut(&p.text, DISCORD_MAX_CHARS),
            "allowed_mentions": { "parse": [] },
        }),
        PayloadFormat::SlackV1 => serde_json::json!({ "text": slack_escape(&p.text) }),
        PayloadFormat::TeamsCardV1 => serde_json::json!({
            "type": "message",
            "attachments": [{
                "contentType": "application/vnd.microsoft.card.adaptive",
                "contentUrl": null,
                "content": {
                    "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                    "type": "AdaptiveCard",
                    "version": "1.4",
                    "body": [{ "type": "TextBlock", "text": p.text, "wrap": true }],
                },
            }],
        }),
    };
    serde_json::to_vec(&body).expect("JSON values serialize")
}

/// `text` cut to at most `max` characters, the last one [`CUT_MARK`] when cut.
fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push(CUT_MARK);
    out
}

/// `text` with the three characters Slack reads as markup escaped, so a spoken "<!channel>"
/// stays text.
fn slack_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
