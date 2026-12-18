//! Secret storage. Real secrets live only in Windows Credential Manager.
//!
//! Errors carry a short error code only, never a secret value.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::destination::DestinationId;
use keyring_core::{CredentialStore, Entry, Error as KrError};

const SERVICE: &str = "ScribeHook";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SecretKey {
    ElevenLabsApiKey,
    DestinationUrl(DestinationId),
    DestinationSecret(DestinationId),
}

impl SecretKey {
    /// Credential account name.
    pub fn account(&self) -> String {
        match self {
            SecretKey::ElevenLabsApiKey => "elevenlabs_api_key".to_owned(),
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
    fn api_key_target_name_is_stable() {
        assert_eq!(
            target_name("ScribeHook", &SecretKey::ElevenLabsApiKey),
            "ScribeHook:elevenlabs_api_key"
        );
    }

    #[test]
    fn target_name_is_stable() {
        assert_eq!(
            target_name(
                "ScribeHook",
                &SecretKey::DestinationUrl(DestinationId::default_id())
            ),
            "ScribeHook:destination:default:url"
        );
    }
}
