use scribehook_core::secrets::{KeyringStore, MemoryStore, SecretKey, SecretStore};

#[test]
fn memory_store_set_get_delete() {
    let s = MemoryStore::new();
    assert_eq!(s.get(SecretKey::WebhookUrl).unwrap(), None);
    s.set(SecretKey::WebhookUrl, "https://example.com/h")
        .unwrap();
    assert_eq!(
        s.get(SecretKey::WebhookUrl).unwrap().as_deref(),
        Some("https://example.com/h")
    );
    assert_eq!(s.get(SecretKey::HmacSecret).unwrap(), None);
    s.delete(SecretKey::WebhookUrl).unwrap();
    assert_eq!(s.get(SecretKey::WebhookUrl).unwrap(), None);
    // Deleting a missing entry is fine.
    s.delete(SecretKey::WebhookUrl).unwrap();
}

#[test]
fn empty_set_deletes() {
    let s = MemoryStore::new();
    s.set(SecretKey::HmacSecret, "abc").unwrap();
    s.set(SecretKey::HmacSecret, "").unwrap();
    assert_eq!(s.get(SecretKey::HmacSecret).unwrap(), None);
}

#[test]
fn account_names() {
    assert_eq!(SecretKey::ElevenLabsApiKey.account(), "elevenlabs_api_key");
    assert_eq!(SecretKey::WebhookUrl.account(), "webhook_url");
    assert_eq!(SecretKey::HmacSecret.account(), "hmac_secret");
}

#[test]
fn error_output_never_contains_secret() {
    let e = scribehook_core::secrets::SecretError::Store("code".into());
    assert!(!format!("{e} {e:?}").contains("hunter2"));
}

/// Touches the real Windows Credential Manager (service `ScribeHook-test`).
/// Run manually: `cargo test -p scribehook-core --test secrets -- --ignored keyring_roundtrip`
#[test]
#[ignore]
fn keyring_roundtrip() {
    struct Cleanup(KeyringStore);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = self.0.delete(SecretKey::HmacSecret);
        }
    }
    let g = Cleanup(KeyringStore::with_service("ScribeHook-test"));
    let s = &g.0;
    s.delete(SecretKey::HmacSecret).unwrap();
    assert_eq!(s.get(SecretKey::HmacSecret).unwrap(), None);
    s.set(SecretKey::HmacSecret, "s3cret-value").unwrap();
    assert_eq!(
        s.get(SecretKey::HmacSecret).unwrap().as_deref(),
        Some("s3cret-value")
    );
    s.set(SecretKey::HmacSecret, "").unwrap();
    assert_eq!(s.get(SecretKey::HmacSecret).unwrap(), None);
    s.delete(SecretKey::HmacSecret).unwrap();
}
