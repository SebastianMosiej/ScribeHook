//! The main window's draft: settings and secret edits that stay out of effect until Save.
//!
//! Secret values entered in the window live only here (zeroized on drop) until [`apply`]
//! writes them to the secret store; they are never written to the settings file, never
//! logged and never shown back (`Debug` is redacted).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use scribehook_core::destination::DestinationId;
use scribehook_core::pipeline::ConfigFix;
use scribehook_core::secrets::{SecretError, SecretKey, SecretStore};
use scribehook_core::settings::{self, Settings, SettingsError, TranscriptionProvider};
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
    /// API keys, by transcription service: a key stays with the service it was typed
    /// for, whichever the draft names when it is saved.
    pub api_keys: BTreeMap<TranscriptionProvider, SecretField>,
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

    /// The edit of `provider`'s API key, for its field. Call [`Self::drop_unchanged`]
    /// after the field, so an untouched one leaves no entry behind.
    pub fn api_key_mut(&mut self, provider: TranscriptionProvider) -> &mut SecretField {
        self.api_keys.entry(provider).or_default()
    }

    /// Forgets API key entries left `Unchanged`: edits equal to no edits compare equal, so
    /// drawing the field does not look like a change to the window.
    pub fn drop_unchanged(&mut self) {
        self.api_keys.retain(|_, f| *f != SecretField::Unchanged);
    }

    /// The pending change for `key`, if any.
    pub fn get(&self, key: &SecretKey) -> Option<&SecretField> {
        match key {
            SecretKey::ApiKey(p) => self.api_keys.get(p),
            SecretKey::DestinationUrl(id) => self.urls.get(id),
            SecretKey::DestinationSecret(id) => self.auth.get(id),
        }
    }

    /// Each changed secret with its store key.
    fn changes(&self) -> impl Iterator<Item = (SecretKey, &SecretField)> {
        let api = self
            .api_keys
            .iter()
            .map(|(p, f)| (SecretKey::ApiKey(*p), f));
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
        edited_part(&self.settings) != edited_part(&self.base) || !self.secrets.is_empty()
    }

    /// Drops every change.
    pub fn revert(&mut self) {
        self.settings = self.base.clone();
        self.secrets = SecretEdits::default();
    }

    /// Applies edit to the saved settings and the draft alike, in memory only (newly seen
    /// microphones: written with the next save of either kind).
    pub fn rebase(&mut self, edit: impl Fn(&mut Settings)) {
        edit(&mut self.base);
        edit(&mut self.settings);
    }

    /// After a successful [`apply`]: the draft's settings are now the saved ones.
    pub fn mark_saved(&mut self) {
        self.base = self.settings.clone();
        self.secrets = SecretEdits::default();
    }
}

/// Writes `edit` into the saved settings at `path` and applies it to the draft as well,
/// leaving the draft's own unsaved edits unsaved (for values saved outside Save: the last
/// tab and window positions).
///
/// # Errors
/// The file could not be written; the draft is then unchanged.
pub fn persist_saved(
    draft: &mut Draft,
    path: &Path,
    edit: impl Fn(&mut Settings),
) -> Result<(), SettingsError> {
    let mut saved = draft.base.clone();
    edit(&mut saved);
    settings::save(path, &saved)?;
    draft.base = saved;
    edit(&mut draft.settings);
    Ok(())
}

/// The settings as the window edits them: the last tab and window positions are saved
/// on their own ([`persist_saved`]) and never count as an edit.
fn edited_part(s: &Settings) -> Settings {
    Settings {
        main_tab: Default::default(),
        windows: Default::default(),
        ..s.clone()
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
    /// Language, model, service address, source, audio-event tagging or the API key:
    /// reconfigure the transcriber.
    pub transcription: bool,
    /// Destinations, the active one, or their URLs or secrets.
    pub destinations: bool,
    /// The working folder or the archive settings.
    pub dirs: bool,
    /// Start with Windows.
    pub autostart: bool,
    /// The color theme: apply it.
    pub theme: bool,
}

/// Why a save failed. Carries no secret and no path.
#[derive(Debug)]
pub enum ApplyError {
    /// The secret store refused a new value; the settings file was not touched (values
    /// stored before it stay stored, unused until a save succeeds).
    Secret(SecretError),
    /// The settings file could not be written; new values are stored, nothing was
    /// deleted.
    Settings(SettingsError),
    /// The settings were saved, but a secret to remove could not be deleted.
    Cleanup(SecretError),
}

/// Saves the draft in the order that never leaves the saved settings pointing at a
/// missing secret: new values first, then the settings file, then deletions (the old
/// settings may still need a secret until the new file is written). Stops at the first
/// failure.
///
/// # Errors
/// [`ApplyError`].
pub fn apply(draft: &Draft, store: &dyn SecretStore, path: &Path) -> Result<Applied, ApplyError> {
    let removes = |f: &SecretField| match f {
        SecretField::Set(v) => v.is_empty(),
        SecretField::Clear => true,
        SecretField::Unchanged => false,
    };
    for (key, field) in draft.secrets.changes().filter(|(_, f)| !removes(f)) {
        if let SecretField::Set(v) = field {
            store.put(&key, v).map_err(ApplyError::Secret)?;
        }
    }
    settings::save(path, &draft.settings).map_err(ApplyError::Settings)?;
    for (key, _) in draft.secrets.changes().filter(|(_, f)| removes(f)) {
        store.delete(&key).map_err(ApplyError::Cleanup)?;
    }
    Ok(changes(draft))
}

/// What the draft would change compared with what is saved.
pub fn changes(draft: &Draft) -> Applied {
    let (old, new, secrets) = (&draft.base, &draft.settings, &draft.secrets);
    let is_api_key = |k: &SecretKey| matches!(k, SecretKey::ApiKey(_));
    let api_key_changed = secrets.changes().any(|(k, _)| is_api_key(&k));
    let destination_secrets = secrets.changes().any(|(k, _)| !is_api_key(&k));
    Applied {
        hotkey: old.hotkey != new.hotkey,
        language: old.ui_language != new.ui_language,
        microphones: old.microphones != new.microphones,
        transcription: old.transcription != new.transcription
            || old.source != new.source
            || api_key_changed,
        destinations: old.destinations != new.destinations
            || old.active_destination != new.active_destination
            || destination_secrets,
        dirs: old.work_dir != new.work_dir || old.archive != new.archive,
        autostart: old.autostart != new.autostart,
        theme: old.theme != new.theme,
    }
}

/// What the draft would fix for failed jobs: a transcription change (as in [`changes`]),
/// and the destinations that are new or whose entry, URL or secret changed.
pub fn config_fix(draft: &Draft) -> ConfigFix {
    let (old, new, secrets) = (&draft.base, &draft.settings, &draft.secrets);
    let edited = |id: &DestinationId| {
        [&secrets.urls, &secrets.auth]
            .iter()
            .any(|m| m.get(id).is_some_and(|f| *f != SecretField::Unchanged))
    };
    let destinations = new
        .destinations
        .iter()
        .filter(|d| old.destinations.iter().find(|o| o.id == d.id) != Some(*d) || edited(&d.id))
        .map(|d| d.id.clone())
        .collect();
    ConfigFix {
        transcription: changes(draft).transcription,
        destinations,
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
    // The trait returns a plain `String`: the copy lives only for one validation check.
    fn get(&self, k: &SecretKey) -> Result<Option<String>, SecretError> {
        match self.edits.get(k) {
            Some(SecretField::Set(v)) if !v.is_empty() => Ok(Some(v.to_string())),
            Some(SecretField::Set(_) | SecretField::Clear) => Ok(None),
            Some(SecretField::Unchanged) | None => self.store.get(k),
        }
    }

    // A view only answers questions; writing goes through `apply`.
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

    #[test]
    fn an_api_key_field_drawn_but_untouched_leaves_no_edit() {
        let mut edits = SecretEdits::default();
        let _ = edits.api_key_mut(TranscriptionProvider::ElevenLabs);
        edits.drop_unchanged();
        assert_eq!(edits, SecretEdits::default());
        *edits.api_key_mut(TranscriptionProvider::ElevenLabs) = SecretField::Clear;
        edits.drop_unchanged();
        assert_ne!(edits, SecretEdits::default(), "a real edit stays");
    }

    fn set(v: &str) -> SecretField {
        SecretField::Set(Zeroizing::new(v.to_string()))
    }

    fn id() -> DestinationId {
        DestinationId::default_id()
    }

    fn window_placement(x: i32) -> settings::WindowPlacement {
        settings::WindowPlacement {
            x,
            y: 20,
            w: 300,
            h: 200,
            monitor: r"\\.\DISPLAY1".into(),
        }
    }

    #[test]
    fn placement_save_does_not_clobber_draft() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut d = Draft::new(Settings::default());
        d.settings.hotkey = "Ctrl+Alt+F9".into();
        persist_saved(&mut d, &path, |s| {
            s.windows
                .insert(settings::WIN_MAIN.into(), window_placement(10));
        })
        .unwrap();

        let want = Some(window_placement(10));
        let on_disk = settings::load(&path).unwrap();
        assert_eq!(on_disk.windows.get(settings::WIN_MAIN), want.as_ref());
        assert_eq!(
            on_disk.hotkey,
            Settings::default().hotkey,
            "the edit stays unsaved"
        );
        assert_eq!(d.settings.hotkey, "Ctrl+Alt+F9");
        assert!(d.is_dirty());
        assert_eq!(d.base().windows.get(settings::WIN_MAIN), want.as_ref());
        assert_eq!(d.settings.windows.get(settings::WIN_MAIN), want.as_ref());
    }

    #[test]
    fn reset_widget_removes_saved_position() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut saved = Settings::default();
        saved
            .windows
            .insert(settings::WIN_WIDGET.into(), window_placement(5));
        saved
            .windows
            .insert(settings::WIN_MAIN.into(), window_placement(10));
        let mut d = Draft::new(saved);
        persist_saved(&mut d, &path, |s| {
            s.windows.remove(settings::WIN_WIDGET);
        })
        .unwrap();

        let on_disk = settings::load(&path).unwrap();
        assert!(!on_disk.windows.contains_key(settings::WIN_WIDGET));
        assert_eq!(
            on_disk.windows.get(settings::WIN_MAIN),
            Some(&window_placement(10))
        );
        assert!(!d.base().windows.contains_key(settings::WIN_WIDGET));
        assert!(!d.is_dirty());
    }

    #[test]
    fn a_theme_change_is_applied_alone() {
        let mut d = Draft::new(Settings::default());
        d.settings.theme = settings::ThemeChoice::Fixed {
            theme: settings::ThemeId::NordPolarNight,
        };
        let applied = changes(&d);
        assert!(applied.theme);
        assert_eq!(
            Applied {
                theme: false,
                ..applied
            },
            Applied::default()
        );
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
        *d.secrets.api_key_mut(TranscriptionProvider::ElevenLabs) = set("k");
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
        *d.secrets.api_key_mut(TranscriptionProvider::ElevenLabs) = set("key-1");
        d.secrets
            .urls
            .insert(id(), set("https://example.invalid/hook"));
        d.secrets.auth.insert(id(), SecretField::Clear);
        apply(&d, &store, &path).unwrap();
        assert_eq!(
            store
                .get(&SecretKey::ApiKey(TranscriptionProvider::ElevenLabs))
                .unwrap()
                .as_deref(),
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
        *d.secrets.api_key_mut(TranscriptionProvider::ElevenLabs) = set("key-1");
        assert!(matches!(
            apply(&d, &BrokenStore, &path),
            Err(ApplyError::Secret(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn a_fix_names_the_destinations_a_save_changed() {
        let mut d = Draft::new(Settings::default());
        d.settings.ui_language = scribehook_core::settings::UiLanguage::tag("pl");
        assert_eq!(config_fix(&d), ConfigFix::default());
        d.secrets.auth.insert(id(), set("s"));
        assert_eq!(config_fix(&d).destinations, vec![id()]);
        let mut d = Draft::new(Settings::default());
        d.settings.destinations[0].follow_redirects ^= true;
        d.settings.transcription.language = "de".into();
        assert_eq!(
            config_fix(&d),
            ConfigFix {
                transcription: true,
                destinations: vec![id()],
            }
        );
    }

    #[test]
    fn applied_reports_changed_parts() {
        let mut d = Draft::new(Settings::default());
        assert_eq!(changes(&d), Applied::default());
        d.settings.hotkey = "Ctrl+Alt+F9".into();
        d.settings.transcription.model = "other".into();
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
        *d.secrets.api_key_mut(TranscriptionProvider::ElevenLabs) = set("k");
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
        d.settings.ui_language = scribehook_core::settings::UiLanguage::tag("pl");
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
        store
            .put(
                &SecretKey::ApiKey(TranscriptionProvider::ElevenLabs),
                "saved",
            )
            .unwrap();
        store.put(&SecretKey::DestinationSecret(id()), "s").unwrap();
        let mut edits = SecretEdits::default();
        edits.urls.insert(id(), set("https://example.invalid/hook"));
        edits.auth.insert(id(), SecretField::Clear);
        let view = DraftSecretView::new(store, edits);
        assert_eq!(
            view.get(&SecretKey::ApiKey(TranscriptionProvider::ElevenLabs))
                .unwrap()
                .as_deref(),
            Some("saved")
        );
        assert!(
            view.get(&SecretKey::DestinationUrl(id()))
                .unwrap()
                .is_some()
        );
        assert_eq!(view.get(&SecretKey::DestinationSecret(id())).unwrap(), None);
        assert!(
            view.put(&SecretKey::ApiKey(TranscriptionProvider::ElevenLabs), "x")
                .is_err(),
            "read-only"
        );
    }

    #[test]
    fn empty_value_deletes_the_secret() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::new();
        store
            .put(&SecretKey::ApiKey(TranscriptionProvider::ElevenLabs), "old")
            .unwrap();
        let mut d = Draft::new(Settings::default());
        *d.secrets.api_key_mut(TranscriptionProvider::ElevenLabs) = set("");
        apply(&d, &store, &dir.path().join("settings.json")).unwrap();
        assert_eq!(
            store
                .get(&SecretKey::ApiKey(TranscriptionProvider::ElevenLabs))
                .unwrap(),
            None
        );
    }

    #[test]
    fn deletes_wait_for_the_settings_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::new();
        store.put(&SecretKey::DestinationSecret(id()), "s").unwrap();
        let mut d = Draft::new(Settings::default());
        d.secrets.auth.insert(id(), SecretField::Clear);
        *d.secrets.api_key_mut(TranscriptionProvider::ElevenLabs) = set("new");
        // A directory cannot be written as the settings file.
        let r = apply(&d, &store, dir.path());
        assert!(matches!(r, Err(ApplyError::Settings(_))), "{r:?}");
        assert_eq!(
            store
                .get(&SecretKey::DestinationSecret(id()))
                .unwrap()
                .as_deref(),
            Some("s"),
            "the saved settings may still need it"
        );
        assert_eq!(
            store
                .get(&SecretKey::ApiKey(TranscriptionProvider::ElevenLabs))
                .unwrap()
                .as_deref(),
            Some("new")
        );
    }

    #[test]
    fn window_state_is_not_an_edit() {
        let mut d = Draft::new(Settings::default());
        d.settings.main_tab = scribehook_core::settings::MainTab::General;
        d.settings.windows.insert(
            "widget".into(),
            scribehook_core::settings::WindowPlacement {
                x: 1,
                y: 2,
                w: 3,
                h: 4,
                monitor: "m".into(),
            },
        );
        assert!(!d.is_dirty());
        assert_eq!(changes(&d), Applied::default());
    }

    #[test]
    fn rebase_changes_saved_and_draft_alike() {
        let mut d = Draft::new(Settings::default());
        d.settings.hotkey = "Ctrl+Alt+F9".into();
        d.rebase(|s| s.notify_on_success = !s.notify_on_success);
        assert_eq!(d.base().notify_on_success, d.settings.notify_on_success);
        assert_ne!(
            d.base().notify_on_success,
            Settings::default().notify_on_success
        );
        assert_eq!(
            changes(&d),
            Applied {
                hotkey: true,
                ..Applied::default()
            },
            "the edit stays"
        );
    }

    #[test]
    fn secret_debug_is_redacted() {
        let text = format!("{:?}", set("very-secret"));
        assert!(!text.contains("very-secret"), "{text}");
    }
}
