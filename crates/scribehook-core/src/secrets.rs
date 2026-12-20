//! Secret storage. Real secrets live only in Windows Credential Manager.
//!
//! Errors carry a short error code only, never a secret value.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::destination::DestinationId;
use crate::settings::TranscriptionProvider;
use keyring_core::{CredentialStore, Entry, Error as KrError};

/// Credential Manager service of the real app. Only the app (and a user who passes it
/// explicitly) touches it.
pub const SERVICE: &str = "ScribeHook";
/// Credential Manager service of the developer CLI by default, so development never
/// reads or overwrites the real secrets.
pub const DEV_SERVICE: &str = "ScribeHook-dev";

/// CLI name of [`SecretKey::ApiKey`] of ElevenLabs.
/// CLI name of [`SecretKey::DestinationUrl`].
const NAME_DESTINATION_URL: &str = "destination-url";
/// CLI name of [`SecretKey::DestinationSecret`].
const NAME_DESTINATION_SECRET: &str = "destination-secret";

/// A secret name that does not fit its destination argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecretNameError {
    #[error("unknown secret name")]
    Unknown,
    #[error("this secret takes a destination id")]
    NeedsDestination,
    #[error("this secret takes no destination id")]
    UnexpectedDestination,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SecretKey {
    /// A transcription service's API key.
    ApiKey(TranscriptionProvider),
    DestinationUrl(DestinationId),
    DestinationSecret(DestinationId),
}

type KeyBuilder = fn(Option<&DestinationId>) -> Option<SecretKey>;

impl SecretKey {
    /// THE table of the destination secrets' command-line names: name and the builder
    /// that turns the destination id into the key (`None` without one). An API key's
    /// name is its service's ([`TranscriptionProvider::key_cli_name`]).
    const NAMES: [(&'static str, KeyBuilder); 2] = [
        (NAME_DESTINATION_URL, |id| {
            id.cloned().map(SecretKey::DestinationUrl)
        }),
        (NAME_DESTINATION_SECRET, |id| {
            id.cloned().map(SecretKey::DestinationSecret)
        }),
    ];

    /// Every command-line secret name.
    pub fn names() -> impl Iterator<Item = &'static str> {
        let keys = TranscriptionProvider::ALL
            .into_iter()
            .map(|p| p.key_cli_name());
        keys.chain(Self::NAMES.iter().map(|(n, _)| *n))
    }

    /// The key for a command-line `name`; destination secrets need `id`, the API key
    /// takes none.
    pub fn from_name(name: &str, id: Option<&DestinationId>) -> Result<Self, SecretNameError> {
        if let Some(p) = TranscriptionProvider::ALL
            .into_iter()
            .find(|p| p.key_cli_name() == name)
        {
            return match id {
                None => Ok(SecretKey::ApiKey(p)),
                Some(_) => Err(SecretNameError::UnexpectedDestination),
            };
        }
        let (_, build) = Self::NAMES
            .iter()
            .find(|(n, _)| *n == name)
            .ok_or(SecretNameError::Unknown)?;
        build(id).ok_or(if id.is_some() {
            SecretNameError::UnexpectedDestination
        } else {
            SecretNameError::NeedsDestination
        })
    }

    /// The command-line name of this key (inverse of [`from_name`](Self::from_name)).
    pub fn name(&self) -> &'static str {
        match self {
            SecretKey::ApiKey(p) => p.key_cli_name(),
            SecretKey::DestinationUrl(_) => NAME_DESTINATION_URL,
            SecretKey::DestinationSecret(_) => NAME_DESTINATION_SECRET,
        }
    }

    /// Credential account name.
    pub fn account(&self) -> String {
        match self {
            SecretKey::ApiKey(p) => p.key_account().to_owned(),
            SecretKey::DestinationUrl(id) => format!("destination:{}:url", id.as_str()),
            SecretKey::DestinationSecret(id) => format!("destination:{}:secret", id.as_str()),
        }
    }
}

/// Secret store failure. Holds only a non-secret error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    #[error("secret store error: {0}")]
    Store(&'static str),
}

pub trait SecretStore: Send + Sync {
    /// `Ok(None)` when the entry does not exist.
    fn get(&self, k: &SecretKey) -> Result<Option<String>, SecretError>;
    /// Write a non-empty value. Never called with an empty value; stores write unconditionally.
    fn put(&self, k: &SecretKey, v: &str) -> Result<(), SecretError>;
    /// An empty value is equivalent to `delete`.
    fn set(&self, k: &SecretKey, v: &str) -> Result<(), SecretError> {
        if v.is_empty() {
            self.delete(k)
        } else {
            self.put(k, v)
        }
    }
    /// Idempotent: deleting a missing entry succeeds.
    fn delete(&self, k: &SecretKey) -> Result<(), SecretError>;
}

/// Windows Credential Manager store (generic credentials, local-machine persistence).
pub struct KeyringStore {
    service: String,
    store: Result<Arc<CredentialStore>, SecretError>,
}

impl KeyringStore {
    pub fn new() -> Self {
        Self::with_service(SERVICE)
    }

    /// Use a different service name (for tests).
    pub fn with_service(service: &str) -> Self {
        Self {
            service: service.to_owned(),
            store: windows_native_keyring_store::Store::new()
                .map(|s| s as Arc<CredentialStore>)
                .map_err(|e| SecretError::Store(error_code(&e))),
        }
    }

    fn entry(&self, k: &SecretKey) -> Result<Entry, SecretError> {
        let store = self.store.as_ref().map_err(|e| *e)?;
        let target = target_name(&self.service, k);
        let mods = HashMap::from([("target", target.as_str()), ("persistence", "Local")]);
        store
            .build(&self.service, &k.account(), Some(&mods))
            .map_err(|e| SecretError::Store(error_code(&e)))
    }
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Credential Manager target name. Changing it orphans stored secrets.
fn target_name(service: &str, k: &SecretKey) -> String {
    format!("{service}:{}", k.account())
}

/// Map a keyring error to a fixed code; never forwards payloads (they may hold secret bytes).
fn error_code(e: &KrError) -> &'static str {
    match e {
        KrError::PlatformFailure(_) => "platform_failure",
        KrError::NoStorageAccess(_) => "no_storage_access",
        KrError::NoEntry => "no_entry",
        KrError::BadEncoding(_) => "bad_encoding",
        KrError::BadDataFormat(..) => "bad_data_format",
        KrError::BadStoreFormat(_) => "bad_store_format",
        KrError::TooLong(..) => "too_long",
        KrError::Invalid(..) => "invalid",
        KrError::Ambiguous(_) => "ambiguous",
        KrError::NoDefaultStore => "no_default_store",
        KrError::NotSupportedByStore(_) => "not_supported",
        _ => "unknown",
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, k: &SecretKey) -> Result<Option<String>, SecretError> {
        match self.entry(k)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(KrError::NoEntry) => Ok(None),
            Err(e) => Err(SecretError::Store(error_code(&e))),
        }
    }

    fn put(&self, k: &SecretKey, v: &str) -> Result<(), SecretError> {
        self.entry(k)?
            .set_password(v)
            .map_err(|e| SecretError::Store(error_code(&e)))
    }

    fn delete(&self, k: &SecretKey) -> Result<(), SecretError> {
        match self.entry(k)?.delete_credential() {
            Ok(()) | Err(KrError::NoEntry) => Ok(()),
            Err(e) => Err(SecretError::Store(error_code(&e))),
        }
    }
}

/// In-memory store for tests.
#[derive(Default)]
pub struct MemoryStore {
    map: Mutex<HashMap<SecretKey, String>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<SecretKey, String>> {
        self.map.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, k: &SecretKey) -> Result<Option<String>, SecretError> {
        Ok(self.lock().get(k).cloned())
    }

    fn put(&self, k: &SecretKey, v: &str) -> Result<(), SecretError> {
        self.lock().insert(k.clone(), v.to_owned());
        Ok(())
    }

    fn delete(&self, k: &SecretKey) -> Result<(), SecretError> {
        self.lock().remove(k);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Leaky;
    impl std::fmt::Display for Leaky {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "hunter2")
        }
    }
    impl std::error::Error for Leaky {}

    #[test]
    fn error_codes_never_leak_payloads() {
        let errs = [
            KrError::BadEncoding(b"hunter2".to_vec()),
            KrError::BadDataFormat(b"hunter2".to_vec(), Box::new(Leaky)),
            KrError::Invalid("hunter2".into(), "hunter2".into()),
            KrError::PlatformFailure(Box::new(Leaky)),
            KrError::NoStorageAccess(Box::new(Leaky)),
            KrError::TooLong("hunter2".into(), 1),
            KrError::BadStoreFormat("hunter2".into()),
            KrError::NotSupportedByStore("hunter2".into()),
        ];
        for e in &errs {
            let se = SecretError::Store(error_code(e));
            let out = format!("{se} {se:?}");
            assert!(!out.contains("hunter2"), "leak in {out}");
        }
    }

    #[test]
    fn cli_names_round_trip() {
        let id = DestinationId::default_id();
        for k in [
            SecretKey::ApiKey(TranscriptionProvider::ElevenLabs),
            SecretKey::DestinationUrl(id.clone()),
            SecretKey::DestinationSecret(id.clone()),
        ] {
            let arg = (!matches!(k, SecretKey::ApiKey(_))).then_some(&id);
            assert_eq!(SecretKey::from_name(k.name(), arg), Ok(k));
        }
        assert_eq!(SecretKey::names().count(), 3);
        assert_eq!(
            SecretKey::from_name("nope", None),
            Err(SecretNameError::Unknown)
        );
        assert_eq!(
            SecretKey::from_name("destination-url", None),
            Err(SecretNameError::NeedsDestination)
        );
        assert_eq!(
            SecretKey::from_name("elevenlabs-api-key", Some(&id)),
            Err(SecretNameError::UnexpectedDestination)
        );
    }

    #[test]
    fn api_key_target_name_is_stable() {
        assert_eq!(
            target_name(
                SERVICE,
                &SecretKey::ApiKey(TranscriptionProvider::ElevenLabs)
            ),
            "ScribeHook:elevenlabs_api_key"
        );
    }

    #[test]
    fn target_name_is_stable() {
        assert_eq!(
            target_name(
                SERVICE,
                &SecretKey::DestinationUrl(DestinationId::default_id())
            ),
            "ScribeHook:destination:default:url"
        );
    }
}
