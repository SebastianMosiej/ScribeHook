//! The main window's draft: settings and secret edits that stay out of effect until Save.
//!
//! Secret values entered in the window live only here (zeroized on drop) until [`apply`]
//! writes them to the secret store; they are never written to the settings file, never
//! logged and never shown back (`Debug` is redacted).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use scribehook_core::destination::DestinationId;
use scribehook_core::secrets::{SecretError, SecretKey, SecretStore};
use scribehook_core::settings::{self, Settings, SettingsError};
use zeroize::Zeroizing;

/// A pending change to one secret.
#[derive(Clone, Default, PartialEq, Eq)]
pub enum SecretField {
    /// Keep what the store holds.
    #[default]
    Unchanged,
    /// Store this value (an empty value deletes, as [`SecretStore::set`] does).
    Set(Zeroizing<String>),
    /// Delete the secret.
    Clear,
}

impl std::fmt::Debug for SecretField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SecretField::Unchanged => "Unchanged",
            SecretField::Set(_) => "Set(<redacted>)",
            SecretField::Clear => "Clear",
        })
    }
}

/// Every secret edit of the draft.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretEdits {
    /// The ElevenLabs API key.
    pub api_key: SecretField,
    /// Webhook URLs, by destination.
    pub urls: BTreeMap<DestinationId, SecretField>,
    /// Authentication secrets, by destination.
    pub auth: BTreeMap<DestinationId, SecretField>,
}

impl SecretEdits {
    /// No secret changes.
    pub fn is_empty(&self) -> bool {
        self.changes().next().is_none()
    }

    /// Each changed secret with its store key.
    fn changes(&self) -> impl Iterator<Item = (SecretKey, &SecretField)> {
        let api = std::iter::once((SecretKey::ElevenLabsApiKey, &self.api_key));
        let urls = self
            .urls
            .iter()
            .map(|(id, f)| (SecretKey::DestinationUrl(id.clone()), f));
        let auth = self
            .auth
            .iter()
            .map(|(id, f)| (SecretKey::DestinationSecret(id.clone()), f));
        api.chain(urls)
            .chain(auth)
            .filter(|(_, f)| **f != SecretField::Unchanged)
    }
}

/// The settings being edited, against the saved ones.
#[derive(Debug, Clone)]
pub struct Draft {
    /// The edited settings (the window binds its fields to these).
    pub settings: Settings,
    /// The edited secrets.
    pub secrets: SecretEdits,
    /// The saved settings the draft started from.
    base: Settings,
}

impl Draft {
    /// A draft with no changes to `saved`.
    pub fn new(saved: Settings) -> Self {
        Self {
            settings: saved.clone(),
            secrets: SecretEdits::default(),
            base: saved,
        }
    }

    /// The saved settings the draft compares against.
    pub fn base(&self) -> &Settings {
        &self.base
    }

    /// Something differs from what is saved.
    pub fn is_dirty(&self) -> bool {
        self.settings != self.base || !self.secrets.is_empty()
    }

    /// Drops every change.
    pub fn revert(&mut self) {
        self.settings = self.base.clone();
        self.secrets = SecretEdits::default();
    }

    /// After a successful [`apply`]: the draft's settings are now the saved ones.
    pub fn mark_saved(&mut self) {
        self.base = self.settings.clone();
        self.secrets = SecretEdits::default();
    }
}

/// What a save changed, so the runtime applies just that (no restart, §6.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Applied {
    /// The shortcut text: rebind it.
    pub hotkey: bool,
    /// The UI language: relabel everything.
    pub language: bool,
    /// The microphone list or order: prepare the preferred one again.
    pub microphones: bool,
    /// Language, model, source, audio-event tagging or the API key: reconfigure the
    /// transcriber.
    pub transcription: bool,
    /// Destinations, the active one, or their URLs or secrets.
    pub destinations: bool,
    /// The working folder or the archive settings.
    pub dirs: bool,
    /// Start with Windows.
    pub autostart: bool,
}

/// Why a save failed. Carries no secret and no path.
#[derive(Debug)]
pub enum ApplyError {
    /// The secret store refused a change; the settings file was not touched.
    Secret(SecretError),
    /// The settings file could not be written (the secrets are already stored).
    Settings(SettingsError),
}

/// Saves the draft: secret changes first (set or delete), then the settings file. Stops
/// at the first secret failure, so the settings never point at a secret that was not
/// stored.
///
/// # Errors
/// [`ApplyError`].
pub fn apply(draft: &Draft, store: &dyn SecretStore, path: &Path) -> Result<Applied, ApplyError> {
    for (key, field) in draft.secrets.changes() {
        match field {
            SecretField::Set(v) => store.set(&key, v),
            SecretField::Clear => store.delete(&key),
            SecretField::Unchanged => Ok(()),
        }
        .map_err(ApplyError::Secret)?;
    }
    settings::save(path, &draft.settings).map_err(ApplyError::Settings)?;
    Ok(changes(draft))
}

/// What the draft would change compared with what is saved.
pub fn changes(draft: &Draft) -> Applied {
    let (old, new, secrets) = (&draft.base, &draft.settings, &draft.secrets);
    let destination_secrets = secrets
        .changes()
        .any(|(k, _)| k != SecretKey::ElevenLabsApiKey);
    Applied {
        hotkey: old.hotkey != new.hotkey,
        language: old.ui_language != new.ui_language,
        microphones: old.microphones != new.microphones,
        transcription: old.transcription_language != new.transcription_language
            || old.model_id != new.model_id
            || old.source != new.source
            || old.tag_audio_events != new.tag_audio_events
            || secrets.api_key != SecretField::Unchanged,
        destinations: old.destinations != new.destinations
            || old.active_destination != new.active_destination
            || destination_secrets,
        dirs: old.work_dir != new.work_dir || old.archive != new.archive,
        autostart: old.autostart != new.autostart,
    }
}

/// The secret store as the draft would leave it: edits over the real store, read-only.
/// Lets validation see secrets typed but not yet saved.
pub struct DraftSecretView {
    store: Arc<dyn SecretStore>,
    edits: SecretEdits,
}

impl DraftSecretView {
    /// `edits` over `store`.
    pub fn new(store: Arc<dyn SecretStore>, edits: SecretEdits) -> Self {
        Self { store, edits }
    }
}

impl SecretStore for DraftSecretView {
    fn get(&self, k: &SecretKey) -> Result<Option<String>, SecretError> {
        let edit = match k {
            SecretKey::ElevenLabsApiKey => Some(&self.edits.api_key),
            SecretKey::DestinationUrl(id) => self.edits.urls.get(id),
            SecretKey::DestinationSecret(id) => self.edits.auth.get(id),
        };
        match edit {
            Some(SecretField::Set(v)) if !v.is_empty() => Ok(Some(v.to_string())),
            Some(SecretField::Set(_) | SecretField::Clear) => Ok(None),
            Some(SecretField::Unchanged) | None => self.store.get(k),
        }
    }

    fn put(&self, _: &SecretKey, _: &str) -> Result<(), SecretError> {
        Err(SecretError::Store("read_only"))
    }

    fn delete(&self, _: &SecretKey) -> Result<(), SecretError> {
        Err(SecretError::Store("read_only"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scribehook_core::secrets::MemoryStore;

    fn set(v: &str) -> SecretField {
        SecretField::Set(Zeroizing::new(v.to_string()))
    }

    fn id() -> DestinationId {
        DestinationId::default_id()
    }

    #[test]
    fn draft_dirty_and_revert() {
        let mut d = Draft::new(Settings::default());
        assert!(!d.is_dirty());
        d.settings.hotkey = "Ctrl+Alt+F9".into();
        assert!(d.is_dirty());
        d.revert();
        assert!(!d.is_dirty());
        assert_eq!(d.settings, Settings::default());
        d.secrets.api_key = set("k");
        assert!(d.is_dirty(), "a secret edit alone is a change");
        d.revert();
        assert!(!d.is_dirty());
        assert!(d.secrets.is_empty());
    }

    #[test]
    fn apply_writes_secrets_then_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = MemoryStore::new();
        store
            .put(&SecretKey::DestinationSecret(id()), "old")
            .unwrap();
        let mut d = Draft::new(Settings::default());
        d.settings.hotkey = "Ctrl+Alt+F9".into();
        d.secrets.api_key = set("key-1");
        d.secrets
            .urls
            .insert(id(), set("https://example.invalid/hook"));
        d.secrets.auth.insert(id(), SecretField::Clear);
        apply(&d, &store, &path).unwrap();
        assert_eq!(
            store.get(&SecretKey::ElevenLabsApiKey).unwrap().as_deref(),
            Some("key-1")
        );
        assert_eq!(
            store
                .get(&SecretKey::DestinationUrl(id()))
                .unwrap()
                .as_deref(),
            Some("https://example.invalid/hook")
        );
        assert_eq!(
            store.get(&SecretKey::DestinationSecret(id())).unwrap(),
            None,
            "cleared"
        );
        assert_eq!(settings::load(&path).unwrap().hotkey, "Ctrl+Alt+F9");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("key-1") && !text.contains("example.invalid"),
            "no secret in the file"
        );
    }

    /// Refuses every write.
    struct BrokenStore;
    impl SecretStore for BrokenStore {
        fn get(&self, _: &SecretKey) -> Result<Option<String>, SecretError> {
            Ok(None)
        }
        fn put(&self, _: &SecretKey, _: &str) -> Result<(), SecretError> {
            Err(SecretError::Store("broken"))
        }
        fn delete(&self, _: &SecretKey) -> Result<(), SecretError> {
            Err(SecretError::Store("broken"))
        }
    }

    #[test]
    fn apply_failure_on_secret_leaves_settings_file_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        settings::save(&path, &Settings::default()).unwrap();
        let before = std::fs::read(&path).unwrap();
        let mut d = Draft::new(Settings::default());
        d.settings.hotkey = "Ctrl+Alt+F9".into();
        d.secrets.api_key = set("key-1");
        assert!(matches!(
            apply(&d, &BrokenStore, &path),
            Err(ApplyError::Secret(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn applied_reports_changed_parts() {
        let mut d = Draft::new(Settings::default());
        assert_eq!(changes(&d), Applied::default());
        d.settings.hotkey = "Ctrl+Alt+F9".into();
        d.settings.model_id = "other".into();
        d.settings.autostart = !d.settings.autostart;
        assert_eq!(
            changes(&d),
            Applied {
                hotkey: true,
                transcription: true,
                autostart: true,
                ..Applied::default()
            }
        );
        let mut d = Draft::new(Settings::default());
        d.secrets.api_key = set("k");
        d.secrets
            .urls
            .insert(id(), set("https://example.invalid/hook"));
        assert_eq!(
            changes(&d),
            Applied {
                transcription: true,
                destinations: true,
                ..Applied::default()
            }
        );
        let mut d = Draft::new(Settings::default());
        d.settings.ui_language = scribehook_core::settings::UiLanguage::Pl;
        d.settings.archive.max_days += 1;
        assert_eq!(
            changes(&d),
            Applied {
                language: true,
                dirs: true,
                ..Applied::default()
            }
        );
    }

    #[test]
    fn draft_view_sees_unsaved_secrets() {
        let store = Arc::new(MemoryStore::new());
        store.put(&SecretKey::ElevenLabsApiKey, "saved").unwrap();
        store.put(&SecretKey::DestinationSecret(id()), "s").unwrap();
        let mut edits = SecretEdits::default();
        edits.urls.insert(id(), set("https://example.invalid/hook"));
        edits.auth.insert(id(), SecretField::Clear);
        let view = DraftSecretView::new(store, edits);
        assert_eq!(
            view.get(&SecretKey::ElevenLabsApiKey).unwrap().as_deref(),
            Some("saved")
        );
        assert!(
            view.get(&SecretKey::DestinationUrl(id()))
                .unwrap()
                .is_some()
        );
        assert_eq!(view.get(&SecretKey::DestinationSecret(id())).unwrap(), None);
        assert!(
            view.put(&SecretKey::ElevenLabsApiKey, "x").is_err(),
            "read-only"
        );
    }

    #[test]
    fn secret_debug_is_redacted() {
        let text = format!("{:?}", set("very-secret"));
        assert!(!text.contains("very-secret"), "{text}");
    }
}
