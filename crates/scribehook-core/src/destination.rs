//! Destination profiles: a webhook platform is data (a kind plus one preset row), not a code path.

use std::ops::RangeInclusive;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// How long a delivery waits for the webhook's answer unless the destination says.
pub const DEFAULT_TIMEOUT_SECS: u64 = 30;
/// The waits a destination may set: a workflow that answers only when it finishes (n8n
/// "when last node finishes", a Make webhook response after an LLM step) can need minutes.
/// At least 20 s, longer than the 15 s connect timeout: a shorter wait could run out
/// while still connecting, and that is told apart from a note that was sent only by the
/// connect timeout firing first.
/// (Also in [`crate::limits`], with the other settings' ranges.)
pub const TIMEOUT_SECS_RANGE: RangeInclusive<u64> = 20..=600;

fn default_timeout_secs() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

/// Stable slug naming a destination, `^[a-z0-9][a-z0-9-]{0,31}$`.
/// No `:` is allowed because the id is embedded in Credential Manager account names.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DestinationId(String);

/// A string that is not a valid [`DestinationId`] slug.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid destination id")]
pub struct InvalidDestinationId;

impl DestinationId {
    pub fn new(s: &str) -> Option<Self> {
        s.parse().ok()
    }

    fn parse(s: &str) -> Result<Self, InvalidDestinationId> {
        let bytes = s.as_bytes();
        let ok = (1..=32).contains(&bytes.len())
            && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
            && bytes[1..]
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
        ok.then(|| Self(s.to_owned())).ok_or(InvalidDestinationId)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The id of the destination every fresh install starts with.
    pub fn default_id() -> Self {
        Self("default".to_owned())
    }

    /// `<prefix>-` and 8 random hex digits, or `None` when `prefix` makes no valid id.
    /// A random suffix never brings back a deleted destination's id, which its jobs keep.
    pub fn with_random_suffix(prefix: &str) -> Option<Self> {
        // The last 12 hex digits of a v7 UUID are random; the last 8 of them are taken.
        let random = uuid::Uuid::now_v7().simple().to_string();
        Self::new(&format!("{prefix}-{}", &random[24..]))
    }
}

impl std::str::FromStr for DestinationId {
    type Err = InvalidDestinationId;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl std::fmt::Display for DestinationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for DestinationId {
    type Error = InvalidDestinationId;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::parse(&s)
    }
}

impl From<DestinationId> for String {
    fn from(id: DestinationId) -> String {
        id.0
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum DestinationKind {
    Generic,
    Make,
    Zapier,
    N8n,
    Discord,
    Slack,
    /// A Microsoft Teams workflow ("When a Teams webhook request is received").
    Teams,
}

/// How a payload becomes the request body.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadFormat {
    // Explicit: snake_case would give "scribe_hook_v1".
    #[serde(rename = "scribehook_v1")]
    ScribeHookV1,
    /// A Discord message: the text as `content`, mentions off.
    #[serde(rename = "discord_v1")]
    DiscordV1,
    /// A Slack message: the text as `text`.
    #[serde(rename = "slack_v1")]
    SlackV1,
    /// A Teams message: the text in an Adaptive Card.
    #[serde(rename = "teams_card_v1")]
    TeamsCardV1,
}

/// `Hmac` applies only when the destination secret is set; `HeaderToken` requires one.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    None,
    Hmac,
    HeaderToken { header: String },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    pub id: DestinationId,
    pub kind: DestinationKind,
    pub name: String,
    pub payload_format: PayloadFormat,
    pub auth: AuthMode,
    /// Seconds to wait for the webhook's answer (kept in [`TIMEOUT_SECS_RANGE`] when used).
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// Follow a redirect the webhook answers with (a Google Apps Script web app runs the
    /// note, then redirects to its answer). Off: a redirect is a settings problem.
    #[serde(default)]
    pub follow_redirects: bool,
}

/// Defaults for a [`DestinationKind`]. `expected_hosts` are bare domains that also
/// match their subdomains (`make.com` matches `hook.eu2.make.com`); empty = any host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub payload_format: PayloadFormat,
    pub auth: AuthMode,
    pub expected_hosts: &'static [&'static str],
}

impl DestinationKind {
    pub const ALL: [DestinationKind; 7] = [
        DestinationKind::Generic,
        DestinationKind::Make,
        DestinationKind::Zapier,
        DestinationKind::N8n,
        DestinationKind::Discord,
        DestinationKind::Slack,
        DestinationKind::Teams,
    ];

    /// Stable lowercase name; identical to the serde name.
    pub fn as_str(self) -> &'static str {
        match self {
            DestinationKind::Generic => "generic",
            DestinationKind::Make => "make",
            DestinationKind::Zapier => "zapier",
            DestinationKind::N8n => "n8n",
            DestinationKind::Discord => "discord",
            DestinationKind::Slack => "slack",
            DestinationKind::Teams => "teams",
        }
    }

    /// THE preset table: adding a platform is one variant and one row here.
    pub fn preset(self) -> Preset {
        match self {
            DestinationKind::Generic => Preset {
                payload_format: PayloadFormat::ScribeHookV1,
                auth: AuthMode::Hmac,
                expected_hosts: &[],
            },
            DestinationKind::Make => Preset {
                payload_format: PayloadFormat::ScribeHookV1,
                auth: AuthMode::None,
                expected_hosts: &["make.com"],
            },
            DestinationKind::Zapier => Preset {
                payload_format: PayloadFormat::ScribeHookV1,
                auth: AuthMode::None,
                expected_hosts: &["hooks.zapier.com"],
            },
            DestinationKind::N8n => Preset {
                payload_format: PayloadFormat::ScribeHookV1,
                auth: AuthMode::Hmac,
                expected_hosts: &[],
            },
            // Chat webhooks: the secret is in the URL; they read no signature.
            DestinationKind::Discord => Preset {
                payload_format: PayloadFormat::DiscordV1,
                auth: AuthMode::None,
                expected_hosts: &["discord.com", "discordapp.com"],
            },
            DestinationKind::Slack => Preset {
                payload_format: PayloadFormat::SlackV1,
                auth: AuthMode::None,
                expected_hosts: &["hooks.slack.com"],
            },
            DestinationKind::Teams => Preset {
                payload_format: PayloadFormat::TeamsCardV1,
                auth: AuthMode::None,
                expected_hosts: &["logic.azure.com", "api.powerplatform.com"],
            },
        }
    }
}

/// An unknown destination kind name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("unknown destination kind")]
pub struct UnknownDestinationKind;

impl std::str::FromStr for DestinationKind {
    type Err = UnknownDestinationKind;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|k| k.as_str() == s)
            .ok_or(UnknownDestinationKind)
    }
}

impl Destination {
    pub fn from_preset(id: DestinationId, kind: DestinationKind, name: &str) -> Self {
        let preset = kind.preset();
        Self {
            id,
            kind,
            name: name.to_owned(),
            payload_format: preset.payload_format,
            auth: preset.auth,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            follow_redirects: false,
        }
    }

    /// How long a delivery waits for the answer.
    pub fn timeout(&self) -> Duration {
        let (low, high) = TIMEOUT_SECS_RANGE.into_inner();
        Duration::from_secs(self.timeout_secs.clamp(low, high))
    }
}

/// True when the URL host is one of the kind's expected hosts or a subdomain of one
/// (always true when the kind expects no particular host). Case-insensitive.
pub fn host_matches(kind: DestinationKind, url: &url::Url) -> bool {
    let hosts = kind.preset().expected_hosts;
    if hosts.is_empty() {
        return true;
    }
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    let host = host.strip_suffix('.').unwrap_or(&host);
    hosts.iter().any(|h| {
        let h = h.to_ascii_lowercase();
        host == h
            || host
                .strip_suffix(h.as_str())
                .is_some_and(|rest| rest.ends_with('.'))
    })
}
