//! Secret storage. Real secrets live only in Windows Credential Manager.
//!
//! Errors carry a short error code only, never a secret value.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use keyring_core::{CredentialStore, Entry, Error as KrError};

const SERVICE: &str = "ScribeHook";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretKey {
    ElevenLabsApiKey,
    WebhookUrl,
    HmacSecret,
}

impl SecretKey {
    /// Credential account name.
    pub fn account(self) -> &'static str {
        match self {
            SecretKey::ElevenLabsApiKey => "elevenlabs_api_key",
            SecretKey::WebhookUrl => "webhook_url",
            SecretKey::HmacSecret => "hmac_secret",
        }
    }
}

/// Secret store failure. Holds only a non-secret error code.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("secret store error: {0}")]
    Store(String),
}

pub trait SecretStore: Send + Sync {
    /// `Ok(None)` when the entry does not exist.
    fn get(&self, k: SecretKey) -> Result<Option<String>, SecretError>;
    /// An empty value is equivalent to `delete`.
    fn set(&self, k: SecretKey, v: &str) -> Result<(), SecretError>;
    /// Idempotent: deleting a missing entry succeeds.
    fn delete(&self, k: SecretKey) -> Result<(), SecretError>;
}

/// Windows Credential Manager store (generic credentials, local-machine persistence).
pub struct KeyringStore {
    service: String,
    store: Result<Arc<CredentialStore>, String>,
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
                .map_err(|e| code(&e)),
        }
    }

    fn entry(&self, k: SecretKey) -> Result<Entry, SecretError> {
        let store = self
            .store
            .as_ref()
            .map_err(|c| SecretError::Store(c.clone()))?;
        let target = format!("{}:{}", self.service, k.account());
        let mods = HashMap::from([("target", target.as_str()), ("persistence", "Local")]);
        store
            .build(&self.service, k.account(), Some(&mods))
            .map_err(|e| SecretError::Store(code(&e)))
    }
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Map a keyring error to a fixed code; never forwards payloads (they may hold secret bytes).
fn code(e: &KrError) -> String {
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
    .to_owned()
}

impl SecretStore for KeyringStore {
    fn get(&self, k: SecretKey) -> Result<Option<String>, SecretError> {
        match self.entry(k)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(KrError::NoEntry) => Ok(None),
            Err(e) => Err(SecretError::Store(code(&e))),
        }
    }

    fn set(&self, k: SecretKey, v: &str) -> Result<(), SecretError> {
        if v.is_empty() {
            return self.delete(k);
        }
        self.entry(k)?
            .set_password(v)
            .map_err(|e| SecretError::Store(code(&e)))
    }

    fn delete(&self, k: SecretKey) -> Result<(), SecretError> {
        match self.entry(k)?.delete_credential() {
            Ok(()) | Err(KrError::NoEntry) => Ok(()),
            Err(e) => Err(SecretError::Store(code(&e))),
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
    fn get(&self, k: SecretKey) -> Result<Option<String>, SecretError> {
        Ok(self.lock().get(&k).cloned())
    }

    fn set(&self, k: SecretKey, v: &str) -> Result<(), SecretError> {
        if v.is_empty() {
            self.lock().remove(&k);
        } else {
            self.lock().insert(k, v.to_owned());
        }
        Ok(())
    }

    fn delete(&self, k: SecretKey) -> Result<(), SecretError> {
        self.lock().remove(&k);
        Ok(())
    }
}
