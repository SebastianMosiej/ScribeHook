//! Destination profiles: a webhook platform is data (a kind plus one preset row), not a code path.

use serde::{Deserialize, Serialize};

/// Stable slug naming a destination, `^[a-z0-9][a-z0-9-]{0,31}$`.
/// No `:` is allowed because the id is embedded in Credential Manager account names.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DestinationId(String);

/// A string that is not a valid [`DestinationId`] slug.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid destination id")]
pub struct InvalidDestinationId;

impl DestinationId {
    pub fn new(s: &str) -> Option<Self> {
        let bytes = s.as_bytes();
        let ok = (1..=32).contains(&bytes.len())
            && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
            && bytes[1..]
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
        ok.then(|| Self(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The id of the destination every fresh install starts with.
    pub fn default_id() -> Self {
        Self("default".to_owned())
    }
}

impl TryFrom<String> for DestinationId {
    type Error = InvalidDestinationId;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::new(&s).ok_or(InvalidDestinationId)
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
}

/// How a payload becomes the request body.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PayloadFormat {
    #[serde(rename = "scribehook_v1")]
    ScribeHookV1,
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
    pub const ALL: [DestinationKind; 4] = [
        DestinationKind::Generic,
        DestinationKind::Make,
        DestinationKind::Zapier,
        DestinationKind::N8n,
    ];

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
        }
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
        }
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
    hosts.iter().any(|h| {
        let h = h.to_ascii_lowercase();
        host == h
            || host
                .strip_suffix(h.as_str())
                .is_some_and(|rest| rest.ends_with('.'))
    })
}
