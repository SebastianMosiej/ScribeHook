//! Settings validation: reports every problem at once, as codes (never text).

use crate::destination::{AuthMode, host_matches};
use crate::disk::block_threshold;
use crate::paths::{FsProbe, default_archive_dir, default_work_dir};
use crate::secrets::{SecretKey, SecretStore};
use crate::settings::{MicGroup, Settings};
use std::path::Path;

/// How serious a [`Problem`] is; `Error` sorts before `Warning`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
pub enum Severity {
    /// Blocks recording.
    Error,
    /// Worth showing, but recording may proceed.
    Warning,
}

/// Declaration order is the order in which [`validate`] reports problems.
/// Variants never carry secrets or the webhook URL.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize)]
pub enum Problem {
    /// The secret store failed; reported once instead of "missing" secrets.
    SecretStoreUnavailable,
    ApiKeyMissing,
    /// `active_destination` names no entry in `destinations`.
    ActiveDestinationMissing,
    /// Two destinations share an id.
    DuplicateDestinationId,
    /// The three `WebhookUrl*` problems refer to the active destination's URL.
    WebhookUrlMissing,
    WebhookUrlInvalid,
    WebhookUrlInsecureHttp,
    DestinationUrlUnexpectedHost,
    /// The active destination uses `HeaderToken` auth but has no secret.
    DestinationSecretMissing,
    NoPreferredMicrophone,
    MaxRecordingZero,
    WorkDirNotWritable,
    WorkDirNetwork,
    WorkDirCloudSynced,
    ArchiveDirNotWritable,
    ArchiveDirNetwork,
    ArchiveDirCloudSynced,
    ArchiveUnbounded,
    /// `block` is the computed block threshold (`FromLimit` resolved to bytes).
    WarnNotAboveBlock {
        warn: u64,
        block: u64,
    },
}

impl Problem {
    /// The single severity table.
    pub fn severity(&self) -> Severity {
        use Problem::*;
        match self {
            WebhookUrlInsecureHttp
            | DestinationUrlUnexpectedHost
            | WorkDirCloudSynced
            | ArchiveDirNetwork
            | ArchiveDirCloudSynced
            | ArchiveUnbounded => Severity::Warning,
            SecretStoreUnavailable
            | ApiKeyMissing
            | ActiveDestinationMissing
            | DuplicateDestinationId
            | WebhookUrlMissing
            | WebhookUrlInvalid
            | DestinationSecretMissing
            | NoPreferredMicrophone
            | MaxRecordingZero
            | WorkDirNotWritable
            | WorkDirNetwork
            | ArchiveDirNotWritable
            | WarnNotAboveBlock { .. } => Severity::Error,
        }
    }
}

enum Secret {
    Present(String),
    Missing,
    StoreError,
}

fn read_secret(store: &dyn SecretStore, k: &SecretKey) -> Secret {
    match store.get(k) {
        Ok(Some(v)) if !v.trim().is_empty() => Secret::Present(v),
        Ok(_) => Secret::Missing,
        Err(_) => Secret::StoreError,
    }
}

/// True when any problem is an `Error`, i.e. recording must not start.
pub fn has_errors(problems: &[Problem]) -> bool {
    problems.iter().any(|p| p.severity() == Severity::Error)
}

/// Probes one directory, pushing `[not_writable, network, cloud]` as they apply.
fn check_dir(fs: &dyn FsProbe, dir: &Path, codes: [Problem; 3], out: &mut Vec<Problem>) {
    let [not_writable, network, cloud] = codes;
    if !fs.is_writable(dir) {
        out.push(not_writable);
    }
    if fs.is_network(dir) {
        out.push(network);
    }
    if fs.is_cloud_synced(dir) {
        out.push(cloud);
    }
}

/// Returns all problems in [`Problem`] declaration order (empty = valid).
/// URL and secret checks apply only to the active destination. An `Hmac` secret
/// is optional and therefore not validated.
///
/// The caller must create the work and archive directories (`create_dir_all`)
/// before validating: a missing directory reads as not writable.
pub fn validate(s: &Settings, secrets: &dyn SecretStore, fs: &dyn FsProbe) -> Vec<Problem> {
    let mut out = Vec::new();
    let api = read_secret(secrets, &SecretKey::ElevenLabsApiKey);
    let active = s.destinations.iter().find(|d| d.id == s.active_destination);
    let url = active.map(|d| read_secret(secrets, &SecretKey::DestinationUrl(d.id.clone())));
    let token_secret = active
        .filter(|d| matches!(d.auth, AuthMode::HeaderToken { .. }))
        .map(|d| read_secret(secrets, &SecretKey::DestinationSecret(d.id.clone())));
    if [Some(&api), url.as_ref(), token_secret.as_ref()]
        .into_iter()
        .flatten()
        .any(|r| matches!(r, Secret::StoreError))
    {
        out.push(Problem::SecretStoreUnavailable);
    }
    if matches!(api, Secret::Missing) {
        out.push(Problem::ApiKeyMissing);
    }
    if active.is_none() {
        out.push(Problem::ActiveDestinationMissing);
    }
    let duplicate = s
        .destinations
        .iter()
        .enumerate()
        .any(|(i, d)| s.destinations[..i].iter().any(|e| e.id == d.id));
    if duplicate {
        out.push(Problem::DuplicateDestinationId);
    }
    if let (Some(d), Some(url)) = (active, &url) {
        match url {
            Secret::Missing => out.push(Problem::WebhookUrlMissing),
            Secret::Present(u) => match url::Url::parse(u.trim()) {
                Ok(parsed) if parsed.scheme() == "https" || parsed.scheme() == "http" => {
                    if parsed.scheme() == "http" {
                        out.push(Problem::WebhookUrlInsecureHttp);
                    }
                    if !host_matches(d.kind, &parsed) {
                        out.push(Problem::DestinationUrlUnexpectedHost);
                    }
                }
                _ => out.push(Problem::WebhookUrlInvalid),
            },
            Secret::StoreError => {}
        }
    }
    if matches!(token_secret, Some(Secret::Missing)) {
        out.push(Problem::DestinationSecretMissing);
    }
    if !s.microphones.iter().any(|m| m.group == MicGroup::Preferred) {
        out.push(Problem::NoPreferredMicrophone);
    }
    if s.max_recording_min == 0 {
        out.push(Problem::MaxRecordingZero);
    }
    let work = s.work_dir.clone().unwrap_or_else(default_work_dir);
    check_dir(
        fs,
        &work,
        [
            Problem::WorkDirNotWritable,
            Problem::WorkDirNetwork,
            Problem::WorkDirCloudSynced,
        ],
        &mut out,
    );
    if s.archive.enabled {
        let dir = s.archive.dir.clone().unwrap_or_else(default_archive_dir);
        check_dir(
            fs,
            &dir,
            [
                Problem::ArchiveDirNotWritable,
                Problem::ArchiveDirNetwork,
                Problem::ArchiveDirCloudSynced,
            ],
            &mut out,
        );
        if s.archive.max_days == 0 && s.archive.max_entries == 0 {
            out.push(Problem::ArchiveUnbounded);
        }
    }
    let block = block_threshold(&s.disk.block, s.quality, s.max_recording_min);
    if s.disk.warn_bytes <= block {
        out.push(Problem::WarnNotAboveBlock {
            warn: s.disk.warn_bytes,
            block,
        });
    }
    out
}
