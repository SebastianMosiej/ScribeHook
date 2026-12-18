//! Editing a secret without ever showing the stored value: the field says whether one is
//! saved, takes a new value (masked) or marks the saved one for removal.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui;
use scribehook_core::secrets::{SecretKey, SecretStore};
use zeroize::Zeroizing;

use crate::i18n::{self, Lang, T};
use crate::ui::draft::SecretField;

/// Width of a secret field.
const FIELD_WIDTH: f32 = 320.0;

/// Which secrets the store holds, asked once per key until the next save.
pub struct StoredSecrets {
    store: Arc<dyn SecretStore>,
    known: HashMap<SecretKey, bool>,
}

impl StoredSecrets {
    /// Answers from `store`.
    pub fn new(store: Arc<dyn SecretStore>) -> Self {
        Self {
            store,
            known: HashMap::new(),
        }
    }

    /// The store.
    pub fn store(&self) -> &Arc<dyn SecretStore> {
        &self.store
    }

    /// The store holds a value for `key`. A store that cannot be read counts as holding
    /// none for now (the field then offers to set one; the problem banner reports the
    /// store) and is asked again next time.
    pub fn has(&mut self, key: &SecretKey) -> bool {
        if let Some(&has) = self.known.get(key) {
            return has;
        }
        match self.store.get(key) {
            Ok(v) => {
                self.known.insert(key.clone(), v.is_some());
                v.is_some()
            }
            Err(_) => false,
        }
    }

    /// Forgets the answers (after a save changed the store).
    pub fn forget(&mut self) {
        self.known.clear();
    }
}

/// A masked field for one secret. `stored`: the store holds a value now. Typing sets a
/// new value; emptying the field again keeps the stored one; "Remove" deletes it on save.
pub fn secret_field(
    ui: &mut egui::Ui,
    id_salt: impl egui::AsIdSalt,
    field: &mut SecretField,
    stored: bool,
    lang: Lang,
) {
    ui.horizontal(|ui| {
        // A zeroized copy for the widget; it is wiped when dropped at the end of the frame.
        let mut text = match field {
            SecretField::Set(v) => v.clone(),
            SecretField::Unchanged | SecretField::Clear => Zeroizing::new(String::new()),
        };
        let hint = match field {
            SecretField::Clear => T::SecretWillBeRemoved,
            _ if stored => T::SecretSaved,
            _ => T::SecretNotSet,
        };
        let edit = egui::TextEdit::singleline(&mut *text)
            .id_salt(id_salt)
            .password(true)
            .hint_text(i18n::t(lang, hint))
            .desired_width(FIELD_WIDTH);
        let response = ui.add(edit);
        // egui keeps plain-text undo snapshots of the field in its memory: drop them, so
        // no copy of the secret outlives the frame there (and Ctrl+Z cannot bring back a
        // value after Save or Revert).
        if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), response.id) {
            state.clear_undoer();
            state.store(ui.ctx(), response.id);
        }
        if response.changed() {
            *field = if !text.is_empty() {
                SecretField::Set(text)
            } else if *field == SecretField::Clear {
                SecretField::Clear
            } else {
                SecretField::Unchanged
            };
        }
        if *field == SecretField::Clear {
            if ui.small_button(i18n::t(lang, T::SecretKeep)).clicked() {
                *field = SecretField::Unchanged;
            }
        } else if stored && ui.small_button(i18n::t(lang, T::SecretRemove)).clicked() {
            *field = SecretField::Clear;
        }
    });
}
