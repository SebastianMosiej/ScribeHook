//! The destination list's rules, without UI: free ids, adding from a preset, deleting.

use scribehook_core::destination::{Destination, DestinationId, DestinationKind};
use scribehook_core::secrets::{SecretKey, SecretStore};

use crate::ui::draft::{Draft, SecretField};

/// Why a destination cannot be deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteRefused {
    /// It is the active destination: another one must be made active first.
    Active,
    /// No destination has this id.
    Unknown,
}

/// A new `<kind>-<8 random hex digits>` id that no destination in `existing` uses and
/// `reserved` does not claim. Random, not the first free number: queued and failed jobs
/// keep their destination's id after it is deleted, and a new destination under that id
/// would receive them.
pub fn new_id(
    kind: DestinationKind,
    existing: &[Destination],
    mut reserved: impl FnMut(&DestinationId) -> bool,
) -> DestinationId {
    std::iter::repeat_with(|| DestinationId::with_random_suffix(kind.as_str()))
        // Every kind's name is a valid id prefix.
        .map(|id| id.expect("a kind makes a valid id"))
        .find(|id| !existing.iter().any(|d| d.id == *id) && !reserved(id))
        .expect("an endless supply of ids")
}

/// `id` still has secrets: stored ones, or edits pending in the draft (a deletion that
/// has not been saved yet). Reusing it would hand them to a new destination. A store that
/// cannot be read counts as holding them.
fn has_secrets(draft: &Draft, store: &dyn SecretStore, id: &DestinationId) -> bool {
    let edited = |f: Option<&SecretField>| f.is_some_and(|f| *f != SecretField::Unchanged);
    let pending = edited(draft.secrets.urls.get(id)) || edited(draft.secrets.auth.get(id));
    let stored = |k: SecretKey| !store.get(&k).is_ok_and(|v| v.is_none());
    pending
        || stored(SecretKey::DestinationUrl(id.clone()))
        || stored(SecretKey::DestinationSecret(id.clone()))
}

/// Adds a destination of `kind` named `name` (trimmed) with the kind's preset, under a
/// free id that no stored or pending secret belongs to; returns the id.
pub fn add(
    draft: &mut Draft,
    kind: DestinationKind,
    name: &str,
    store: &dyn SecretStore,
) -> DestinationId {
    let id = new_id(kind, &draft.settings.destinations, |id| {
        has_secrets(draft, store, id)
    });
    let d = Destination::from_preset(id.clone(), kind, name.trim());
    draft.settings.destinations.push(d);
    id
}

/// Deletes destination `id` from the draft. Its secrets are deleted on Save if it was
/// saved; the edits of one added in this draft are dropped.
pub fn delete(draft: &mut Draft, id: &DestinationId) -> Result<(), DeleteRefused> {
    if draft.settings.active_destination == *id {
        return Err(DeleteRefused::Active);
    }
    let Some(at) = draft.settings.destinations.iter().position(|d| d.id == *id) else {
        return Err(DeleteRefused::Unknown);
    };
    draft.settings.destinations.remove(at);
    let saved = draft.base().destinations.iter().any(|d| d.id == *id);
    for edits in [&mut draft.secrets.urls, &mut draft.secrets.auth] {
        if saved {
            edits.insert(id.clone(), SecretField::Clear);
        } else {
            edits.remove(id);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use scribehook_core::destination::AuthMode;
    use scribehook_core::secrets::MemoryStore;
    use scribehook_core::settings::Settings;
    use zeroize::Zeroizing;

    use super::*;

    fn id(s: &str) -> DestinationId {
        DestinationId::new(s).unwrap()
    }

    fn dest(s: &str, kind: DestinationKind) -> Destination {
        Destination::from_preset(id(s), kind, s)
    }

    fn draft_with(extra: &[Destination]) -> Draft {
        let mut s = Settings::default();
        s.destinations.extend_from_slice(extra);
        Draft::new(s)
    }

    /// `<kind>-` and 8 lowercase hex digits.
    fn is_new_form(kind: &str, i: &DestinationId) -> bool {
        i.as_str()
            .strip_prefix(kind)
            .and_then(|r| r.strip_prefix('-'))
            .is_some_and(|s| {
                s.len() == 8
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
    }

    #[test]
    fn new_ids_are_random_so_a_deleted_id_never_comes_back() {
        // Jobs keep their destination's id after it is deleted: a new destination under
        // that id would receive them.
        let existing = [dest("make-1", DestinationKind::Make)];
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            let i = new_id(DestinationKind::Make, &existing, |_| false);
            assert!(is_new_form("make", &i), "{i:?}");
            assert!(seen.insert(i), "never the same id twice");
        }
        assert!(is_new_form(
            "n8n",
            &new_id(DestinationKind::N8n, &existing, |_| false)
        ));
    }

    #[test]
    fn new_id_skips_reserved_ids() {
        let mut asked = 0;
        let i = new_id(DestinationKind::Make, &[], |_| {
            asked += 1;
            asked <= 3
        });
        assert_eq!(asked, 4, "three reserved ids were skipped");
        assert!(is_new_form("make", &i));
    }

    #[test]
    fn add_uses_the_kind_presets_and_keeps_the_active_destination() {
        let store = MemoryStore::new();
        let mut d = draft_with(&[]);
        let make = add(&mut d, DestinationKind::Make, "  Team board  ", &store);
        let generic = add(&mut d, DestinationKind::Generic, "Mine", &store);
        let get = |i: &DestinationId| d.settings.destinations.iter().find(|x| x.id == *i).unwrap();
        assert!(is_new_form("make", &make), "{make:?}");
        assert_eq!(get(&make).auth, AuthMode::None);
        assert_eq!(get(&make).name, "Team board");
        assert_eq!(get(&generic).auth, AuthMode::Hmac);
        assert_eq!(
            d.settings.active_destination,
            DestinationId::default_id(),
            "adding does not activate"
        );
    }

    #[test]
    fn ids_with_stored_or_pending_secrets_are_reserved() {
        let store = MemoryStore::new();
        store
            .put(
                &SecretKey::DestinationUrl(id("make-1")),
                "https://hook.make.com/x",
            )
            .unwrap();
        let mut d = draft_with(&[]);
        d.secrets.auth.insert(id("make-2"), SecretField::Clear);
        assert!(has_secrets(&d, &store, &id("make-1")), "stored");
        assert!(has_secrets(&d, &store, &id("make-2")), "pending");
        assert!(!has_secrets(&d, &store, &id("make-3")));
    }

    #[test]
    fn deleting_the_active_destination_is_refused() {
        let mut d = draft_with(&[]);
        let active = d.settings.active_destination.clone();
        assert_eq!(delete(&mut d, &active), Err(DeleteRefused::Active));
        assert_eq!(delete(&mut d, &id("nope")), Err(DeleteRefused::Unknown));
        assert_eq!(d.settings.destinations.len(), 1);
    }

    #[test]
    fn deleting_a_saved_destination_clears_its_secrets() {
        let mut d = draft_with(&[dest("zapier-1", DestinationKind::Zapier)]);
        let z = id("zapier-1");
        d.secrets
            .urls
            .insert(z.clone(), SecretField::Set(Zeroizing::new("x".into())));
        delete(&mut d, &z).unwrap();
        assert!(d.settings.destinations.iter().all(|x| x.id != z));
        assert_eq!(d.secrets.urls.get(&z), Some(&SecretField::Clear));
        assert_eq!(d.secrets.auth.get(&z), Some(&SecretField::Clear));
    }

    #[test]
    fn deleting_a_new_destination_drops_its_edits() {
        let store = MemoryStore::new();
        let mut d = draft_with(&[]);
        let n = add(&mut d, DestinationKind::N8n, "New", &store);
        d.secrets
            .urls
            .insert(n.clone(), SecretField::Set(Zeroizing::new("x".into())));
        delete(&mut d, &n).unwrap();
        assert!(!d.secrets.urls.contains_key(&n));
        assert!(!d.secrets.auth.contains_key(&n));
        assert!(!d.is_dirty(), "nothing left to save");
    }
}
