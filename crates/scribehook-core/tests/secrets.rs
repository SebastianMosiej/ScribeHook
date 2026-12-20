use scribehook_core::destination::DestinationId;
use scribehook_core::secrets::{KeyringStore, MemoryStore, SecretKey, SecretStore};
use scribehook_core::settings::TranscriptionProvider;

fn url_key() -> SecretKey {
    SecretKey::DestinationUrl(DestinationId::default_id())
}

fn secret_key() -> SecretKey {
    SecretKey::DestinationSecret(DestinationId::default_id())
}

#[test]
fn memory_store_set_get_delete() {
    let s = MemoryStore::new();
    assert_eq!(s.get(&url_key()).unwrap(), None);
    s.set(&url_key(), "https://example.com/h").unwrap();
    assert_eq!(
        s.get(&url_key()).unwrap().as_deref(),
        Some("https://example.com/h")
    );
    assert_eq!(s.get(&secret_key()).unwrap(), None);
    s.delete(&url_key()).unwrap();
    assert_eq!(s.get(&url_key()).unwrap(), None);
    // Deleting a missing entry is fine.
    s.delete(&url_key()).unwrap();
}

#[test]
fn empty_set_deletes() {
    let s = MemoryStore::new();
    s.set(&secret_key(), "abc").unwrap();
    s.set(&secret_key(), "").unwrap();
    assert_eq!(s.get(&secret_key()).unwrap(), None);
}

#[test]
fn account_names() {
    assert_eq!(
        SecretKey::ApiKey(TranscriptionProvider::ElevenLabs).account(),
        "elevenlabs_api_key"
    );
    assert_eq!(url_key().account(), "destination:default:url");
    assert_eq!(secret_key().account(), "destination:default:secret");
}

#[test]
fn set_through_dyn_trait_object() {
    let m = MemoryStore::new();
    let s: &dyn SecretStore = &m;
    s.set(&SecretKey::ApiKey(TranscriptionProvider::ElevenLabs), "k")
        .unwrap();
    assert_eq!(
        s.get(&SecretKey::ApiKey(TranscriptionProvider::ElevenLabs))
            .unwrap()
            .as_deref(),
        Some("k")
    );
    s.set(&SecretKey::ApiKey(TranscriptionProvider::ElevenLabs), "")
        .unwrap();
    assert_eq!(
        s.get(&SecretKey::ApiKey(TranscriptionProvider::ElevenLabs))
            .unwrap(),
        None
    );
}

/// Touches the real Windows Credential Manager (service `ScribeHook-test`).
/// Run manually: `cargo test -p scribehook-core --test secrets -- --ignored keyring_roundtrip`
#[test]
#[ignore]
fn keyring_roundtrip() {
    struct Cleanup(KeyringStore);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = self.0.delete(&secret_key());
        }
    }
    let g = Cleanup(KeyringStore::with_service("ScribeHook-test"));
    let s = &g.0;
    s.delete(&secret_key()).unwrap();
    assert_eq!(s.get(&secret_key()).unwrap(), None);
    s.set(&secret_key(), "s3cret-value").unwrap();
    assert_eq!(
        s.get(&secret_key()).unwrap().as_deref(),
        Some("s3cret-value")
    );
    let uni = "https://example.com/zażółć";
    s.set(&secret_key(), uni).unwrap();
    assert_eq!(s.get(&secret_key()).unwrap().as_deref(), Some(uni));
    s.set(&secret_key(), "").unwrap();
    assert_eq!(s.get(&secret_key()).unwrap(), None);
    s.delete(&secret_key()).unwrap();
}
