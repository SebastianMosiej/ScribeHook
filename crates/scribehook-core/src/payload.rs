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

/// The longest Discord message, in UTF-16 units (as Discord counts); a longer note is
/// sent as several messages.
pub const DISCORD_MAX_CHARS: usize = 2000;
/// The longest Slack message text sent, in characters after escaping: Slack's advice for
/// a readable message (it cuts `text` at 40,000).
pub const SLACK_MAX_CHARS: usize = 4000;
/// The most text bytes (as JSON) in one Teams card: Teams refuses messages over about
/// 28 KB, and the card around the text needs room.
pub const TEAMS_MAX_TEXT_BYTES: usize = 20_000;
/// Room kept in each part of a split note for its "(12/34) " marker.
const MARK_ROOM: usize = 12;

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

/// The request bodies for a destination's payload format, one per message, sent in this
/// order. The one place that matches on [`PayloadFormat`]. The flat JSON is always one
/// body; a chat format splits a note too long for one message into several (see
/// [`chat_parts`]), so no text is ever cut off.
pub fn encode(format: PayloadFormat, p: &Payload) -> Vec<Vec<u8>> {
    let to_bytes = |v: serde_json::Value| serde_json::to_vec(&v).expect("JSON values serialize");
    match format {
        // Serializing this struct (plain strings and numbers) cannot fail.
        PayloadFormat::ScribeHookV1 => {
            vec![serde_json::to_vec(p).expect("Payload serialization cannot fail")]
        }
        // Mentions are off: a spoken "@everyone" must not ping a whole server.
        PayloadFormat::DiscordV1 => chat_parts(format, &p.text)
            .into_iter()
            .map(|text| {
                to_bytes(serde_json::json!({
                    "content": text,
                    "allowed_mentions": { "parse": [] },
                }))
            })
            .collect(),
        PayloadFormat::SlackV1 => chat_parts(format, &p.text)
            .into_iter()
            .map(|text| to_bytes(serde_json::json!({ "text": slack_escape(&text) })))
            .collect(),
        PayloadFormat::TeamsCardV1 => chat_parts(format, &p.text)
            .into_iter()
            .map(|text| {
                to_bytes(serde_json::json!({
                    "type": "message",
                    "attachments": [{
                        "contentType": "application/vnd.microsoft.card.adaptive",
                        "contentUrl": null,
                        "content": {
                            "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                            "type": "AdaptiveCard",
                            "version": "1.4",
                            "body": [{ "type": "TextBlock", "text": text, "wrap": true }],
                        },
                    }],
                }))
            })
            .collect(),
    }
}

/// The messages a chat format sends `text` as: the whole text when it fits one message,
/// otherwise parts in order, each starting with "(k/n) ", split at a space where one is
/// near the end of the room. Each part stays within the format's limit (measured as
/// [`chat_cost`] says); the flat JSON format is never split.
pub fn chat_parts(format: PayloadFormat, text: &str) -> Vec<String> {
    let Some(max) = chat_limit(format) else {
        return vec![text.to_owned()];
    };
    let cost = |s: &str| s.chars().map(|c| chat_cost(format, c)).sum::<usize>();
    if cost(text) <= max {
        return vec![text.to_owned()];
    }
    let room = max - MARK_ROOM;
    let mut parts = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let mut used = 0;
        let mut end = rest.len();
        let mut last_space = None;
        for (i, c) in rest.char_indices() {
            let w = chat_cost(format, c);
            if used + w > room {
                end = i;
                break;
            }
            used += w;
            if c.is_whitespace() {
                last_space = Some(i);
            }
        }
        if end < rest.len()
            && let Some(space) = last_space.filter(|&s| s > end / 2)
        {
            end = space;
        }
        let (head, tail) = rest.split_at(end);
        parts.push(head.trim_end());
        rest = tail.trim_start();
    }
    let n = parts.len();
    parts
        .iter()
        .enumerate()
        .map(|(k, part)| format!("({}/{n}) {part}", k + 1))
        .collect()
}

/// The most a chat format's message holds, as [`chat_cost`] counts; `None` for the flat
/// JSON, which has no limit of its own.
fn chat_limit(format: PayloadFormat) -> Option<usize> {
    match format {
        PayloadFormat::ScribeHookV1 => None,
        PayloadFormat::DiscordV1 => Some(DISCORD_MAX_CHARS),
        PayloadFormat::SlackV1 => Some(SLACK_MAX_CHARS),
        PayloadFormat::TeamsCardV1 => Some(TEAMS_MAX_TEXT_BYTES),
    }
}

/// What one character of the text costs against its format's limit: Discord counts
/// UTF-16 units, Slack characters after [`slack_escape`], Teams bytes in JSON.
fn chat_cost(format: PayloadFormat, c: char) -> usize {
    match format {
        PayloadFormat::ScribeHookV1 => 0,
        PayloadFormat::DiscordV1 => c.len_utf16(),
        PayloadFormat::SlackV1 => match c {
            '&' => 5,
            '<' | '>' => 4,
            _ => 1,
        },
        PayloadFormat::TeamsCardV1 => match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            c if (c as u32) < 0x20 => 6,
            c => c.len_utf8(),
        },
    }
}
/// `text` with the three characters Slack reads as markup escaped, so a spoken "<!channel>"
/// stays text.
fn slack_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
