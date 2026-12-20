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
/// order. The flat JSON is always one body; a chat format splits a note too long for one
/// message into several (see [`chat_parts`]), so no text is ever cut off.
pub fn encode(format: PayloadFormat, p: &Payload) -> Vec<Vec<u8>> {
    let Some(rule) = chat_rule(format) else {
        // Serializing this struct (plain strings and numbers) cannot fail.
        return vec![serde_json::to_vec(p).expect("Payload serialization cannot fail")];
    };
    split(&p.text, rule)
        .iter()
        .map(|text| serde_json::to_vec(&(rule.body)(text)).expect("JSON values serialize"))
        .collect()
}

/// The messages a chat format sends `text` as: the whole text when it fits one message,
/// otherwise parts in order, each starting with "(k/n) ", split at a space where one is
/// near the end of the room. Each part stays within the format's limit; the flat JSON
/// format is never split.
pub fn chat_parts(format: PayloadFormat, text: &str) -> Vec<String> {
    match chat_rule(format) {
        Some(rule) => split(text, rule),
        None => vec![text.to_owned()],
    }
}

/// How a chat format sends a note: the most one message holds, what each character of
/// the text costs against it, and the message body around a part.
#[derive(Clone, Copy)]
struct ChatRule {
    max: usize,
    cost: fn(char) -> usize,
    body: fn(&str) -> serde_json::Value,
}

/// The chat rule of `format`; `None` for the flat JSON, which has no limit of its own.
/// The one place that matches on [`PayloadFormat`].
fn chat_rule(format: PayloadFormat) -> Option<ChatRule> {
    match format {
        PayloadFormat::ScribeHookV1 => None,
        // Discord counts UTF-16 units. Mentions are off: a spoken "@everyone" must not
        // ping a whole server.
        PayloadFormat::DiscordV1 => Some(ChatRule {
            max: DISCORD_MAX_CHARS,
            cost: char::len_utf16,
            body: |text| {
                serde_json::json!({
                    "content": text,
                    "allowed_mentions": { "parse": [] },
                })
            },
        }),
        // Slack: characters after `slack_escape`.
        PayloadFormat::SlackV1 => Some(ChatRule {
            max: SLACK_MAX_CHARS,
            cost: |c| match c {
                '&' => 5,
                '<' | '>' => 4,
                _ => 1,
            },
            body: |text| serde_json::json!({ "text": slack_escape(text) }),
        }),
        // Teams: bytes of the text as JSON.
        PayloadFormat::TeamsCardV1 => Some(ChatRule {
            max: TEAMS_MAX_TEXT_BYTES,
            cost: |c| match c {
                '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
                c if (c as u32) < 0x20 => 6,
                c => c.len_utf8(),
            },
            body: |text| {
                serde_json::json!({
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
                })
            },
        }),
    }
}

/// [`chat_parts`] under `rule`.
fn split(text: &str, rule: ChatRule) -> Vec<String> {
    if text.chars().map(rule.cost).sum::<usize>() <= rule.max {
        return vec![text.to_owned()];
    }
    let room = rule.max - MARK_ROOM;
    let mut parts = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let mut used = 0;
        let mut end = rest.len();
        let mut last_space = None;
        for (i, c) in rest.char_indices() {
            let w = (rule.cost)(c);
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
    // Only blanks: one empty message, as for a short blank note.
    if parts.is_empty() {
        return vec![String::new()];
    }
    let n = parts.len();
    parts
        .iter()
        .enumerate()
        .map(|(k, part)| format!("({}/{n}) {part}", k + 1))
        .collect()
}
/// `text` with the three characters Slack reads as markup escaped, so a spoken "<!channel>"
/// stays text.
fn slack_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
