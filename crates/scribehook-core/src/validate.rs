//! Settings validation: reports every problem at once, as codes (never text).

use crate::disk::block_threshold;
use crate::paths::{FsProbe, default_archive_dir, default_work_dir};
use crate::secrets::{SecretKey, SecretStore};
use crate::settings::{MicGroup, Settings};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// Blocks recording.
    Error,
    Warning,
}

/// Declaration order is the order in which [`validate`] reports problems.
/// Variants never carry secrets or the webhook URL.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum Problem {
    /// The secret store failed; reported once instead of "missing" secrets.
    SecretStoreUnavailable,
    ApiKeyMissing,
    WebhookUrlMissing,
    WebhookUrlInvalid,
    WebhookUrlInsecureHttp,
    NoPreferredMicrophone,
    MaxRecordingZero,
    WorkDirNotWritable,
    WorkDirNetwork,
    WorkDirCloudSynced,
    ArchiveDirNotWritable,
    ArchiveDirNetwork,
    ArchiveDirCloudSynced,
    ArchiveUnbounded,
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
            | WorkDirCloudSynced
            | ArchiveDirNetwork
            | ArchiveDirCloudSynced
            | ArchiveUnbounded => Severity::Warning,
            SecretStoreUnavailable
            | ApiKeyMissing
            | WebhookUrlMissing
            | WebhookUrlInvalid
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

fn read_secret(store: &dyn SecretStore, k: SecretKey) -> Secret {
    match store.get(k) {
        Ok(Some(v)) if !v.trim().is_empty() => Secret::Present(v),
        Ok(_) => Secret::Missing,
        Err(_) => Secret::StoreError,
    }
}

/// Returns all problems in [`Problem`] declaration order (empty = valid).
///
/// The caller must create the work and archive directories (`create_dir_all`)
/// before validating: a missing directory reads as not writable.
pub fn validate(s: &Settings, secrets: &dyn SecretStore, fs: &dyn FsProbe) -> Vec<Problem> {
    let mut out = Vec::new();
    let api = read_secret(secrets, SecretKey::ElevenLabsApiKey);
    let url = read_secret(secrets, SecretKey::WebhookUrl);
    if matches!(api, Secret::StoreError) || matches!(url, Secret::StoreError) {
        out.push(Problem::SecretStoreUnavailable);
    }
    if matches!(api, Secret::Missing) {
        out.push(Problem::ApiKeyMissing);
    }
    match &url {
        Secret::Missing => out.push(Problem::WebhookUrlMissing),
        Secret::Present(u) => match url::Url::parse(u.trim()) {
            Ok(parsed) if parsed.scheme() == "https" => {}
            Ok(parsed) if parsed.scheme() == "http" => out.push(Problem::WebhookUrlInsecureHttp),
            _ => out.push(Problem::WebhookUrlInvalid),
        },
        Secret::StoreError => {}
    }
    if !s.microphones.iter().any(|m| m.group == MicGroup::Preferred) {
        out.push(Problem::NoPreferredMicrophone);
    }
    if s.max_recording_min == 0 {
        out.push(Problem::MaxRecordingZero);
    }
    let work = s.work_dir.clone().unwrap_or_else(default_work_dir);
    if !fs.is_writable(&work) {
        out.push(Problem::WorkDirNotWritable);
    }
    if fs.is_network(&work) {
        out.push(Problem::WorkDirNetwork);
    }
    if fs.is_cloud_synced(&work) {
        out.push(Problem::WorkDirCloudSynced);
    }
    if s.archive.enabled {
        let dir = s.archive.dir.clone().unwrap_or_else(default_archive_dir);
        if !fs.is_writable(&dir) {
            out.push(Problem::ArchiveDirNotWritable);
        }
        if fs.is_network(&dir) {
            out.push(Problem::ArchiveDirNetwork);
        }
        if fs.is_cloud_synced(&dir) {
            out.push(Problem::ArchiveDirCloudSynced);
        }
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
