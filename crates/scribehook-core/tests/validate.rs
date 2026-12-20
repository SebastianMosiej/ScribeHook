use scribehook_core::destination::{AuthMode, Destination, DestinationId, DestinationKind};
use scribehook_core::paths::{FsProbe, default_archive_dir, default_work_dir};
use scribehook_core::secrets::{MemoryStore, SecretError, SecretKey, SecretStore};
use scribehook_core::settings::{BlockMode, MicEntry, MicGroup, Settings, TranscriptionProvider};
use scribehook_core::validate::{Problem, Severity, has_errors, validate};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct FakeFs {
    network: HashSet<PathBuf>,
    /// Local as written, on a share once resolved.
    behind_link: HashSet<PathBuf>,
    cloud: HashSet<PathBuf>,
    unwritable: HashSet<PathBuf>,
}

impl FsProbe for FakeFs {
    fn is_network(&self, p: &Path) -> bool {
        self.network.contains(p)
    }
    fn leads_to_network(&self, p: &Path) -> bool {
        self.behind_link.contains(p)
    }
    fn is_cloud_synced(&self, p: &Path) -> bool {
        self.cloud.contains(p)
    }
    fn is_writable(&self, p: &Path) -> bool {
        !self.unwritable.contains(p)
    }
}

struct FailingStore;

impl SecretStore for FailingStore {
    fn get(&self, _k: &SecretKey) -> Result<Option<String>, SecretError> {
        Err(SecretError::Store("platform_failure"))
    }
    fn put(&self, _k: &SecretKey, _v: &str) -> Result<(), SecretError> {
        Err(SecretError::Store("platform_failure"))
    }
    fn delete(&self, _k: &SecretKey) -> Result<(), SecretError> {
        Err(SecretError::Store("platform_failure"))
    }
}

fn url_key() -> SecretKey {
    SecretKey::DestinationUrl(DestinationId::default_id())
}

fn store(url: &str) -> MemoryStore {
    let m = MemoryStore::new();
    m.put(&SecretKey::ApiKey(TranscriptionProvider::ElevenLabs), "key")
        .unwrap();
    m.put(&url_key(), url).unwrap();
    m
}

fn mic(group: MicGroup) -> MicEntry {
    MicEntry {
        id: "id".into(),
        last_name: "Mic".into(),
        group,
    }
}

fn good_settings() -> Settings {
    Settings {
        microphones: vec![mic(MicGroup::Preferred)],
        ..Settings::default()
    }
}

const HTTPS: &str = "https://example.com/hook";

#[test]
fn fresh_install_reports_every_problem_at_once() {
    let p = validate(
        &Settings::default(),
        &MemoryStore::new(),
        &FakeFs::default(),
    );
    assert_eq!(
        p,
        vec![
            Problem::ApiKeyMissing,
            Problem::WebhookUrlMissing,
            Problem::NoPreferredMicrophone
        ]
    );
}

#[test]
fn complete_config_has_no_problems() {
    assert!(validate(&good_settings(), &store(HTTPS), &FakeFs::default()).is_empty());
}

#[test]
fn whitespace_only_secret_counts_as_missing() {
    let m = MemoryStore::new();
    m.put(
        &SecretKey::ApiKey(TranscriptionProvider::ElevenLabs),
        "  \t",
    )
    .unwrap();
    m.put(&url_key(), " \n").unwrap();
    let p = validate(&good_settings(), &m, &FakeFs::default());
    assert_eq!(p, vec![Problem::ApiKeyMissing, Problem::WebhookUrlMissing]);
}

#[test]
fn url_is_trimmed_before_parsing() {
    let m = store("  https://example.com/hook \n");
    assert!(validate(&good_settings(), &m, &FakeFs::default()).is_empty());
}

#[test]
fn http_url_is_warning_only() {
    let p = validate(
        &good_settings(),
        &store("http://example.com/hook"),
        &FakeFs::default(),
    );
    assert_eq!(p, vec![Problem::WebhookUrlInsecureHttp]);
    assert_eq!(p[0].severity(), Severity::Warning);
}

#[test]
fn ftp_url_invalid() {
    let p = validate(
        &good_settings(),
        &store("ftp://example.com/x"),
        &FakeFs::default(),
    );
    assert_eq!(p, vec![Problem::WebhookUrlInvalid]);
    let p = validate(&good_settings(), &store("not a url"), &FakeFs::default());
    assert_eq!(p, vec![Problem::WebhookUrlInvalid]);
}

#[test]
fn network_work_dir_is_error_network_archive_is_warning() {
    let mut fs = FakeFs::default();
    fs.network.insert(default_work_dir());
    fs.network.insert(default_archive_dir());
    let p = validate(&good_settings(), &store(HTTPS), &fs);
    assert_eq!(p, vec![Problem::WorkDirNetwork, Problem::ArchiveDirNetwork]);
    assert_eq!(p[0].severity(), Severity::Error);
    assert_eq!(p[1].severity(), Severity::Warning);
}

#[test]
fn a_work_dir_that_a_link_leads_to_a_share_is_a_network_error() {
    let mut fs = FakeFs::default();
    fs.behind_link.insert(default_work_dir());
    let p = validate(&good_settings(), &store(HTTPS), &fs);
    assert_eq!(p, vec![Problem::WorkDirNetwork]);
}

#[test]
fn custom_dirs_are_probed_and_archive_skipped_when_disabled() {
    let work = PathBuf::from("W:/work");
    let arch = PathBuf::from("A:/arch");
    let mut fs = FakeFs::default();
    fs.unwritable.insert(work.clone());
    fs.cloud.insert(work.clone());
    fs.unwritable.insert(arch.clone());
    fs.cloud.insert(arch.clone());
    let mut s = good_settings();
    s.work_dir = Some(work);
    s.archive.dir = Some(arch);
    let p = validate(&s, &store(HTTPS), &fs);
    assert_eq!(
        p,
        vec![
            Problem::WorkDirNotWritable,
            Problem::WorkDirCloudSynced,
            Problem::ArchiveDirNotWritable,
            Problem::ArchiveDirCloudSynced
        ]
    );
    s.archive.enabled = false;
    let p = validate(&s, &store(HTTPS), &fs);
    assert_eq!(
        p,
        vec![Problem::WorkDirNotWritable, Problem::WorkDirCloudSynced]
    );
}

#[test]
fn archive_both_limits_zero_warns() {
    let mut s = good_settings();
    s.archive.max_days = 0;
    s.archive.max_entries = 0;
    let p = validate(&s, &store(HTTPS), &FakeFs::default());
    assert_eq!(p, vec![Problem::ArchiveUnbounded]);
    s.archive.max_entries = 5;
    assert!(validate(&s, &store(HTTPS), &FakeFs::default()).is_empty());
    s.archive.max_entries = 0;
    s.archive.enabled = false;
    assert!(validate(&s, &store(HTTPS), &FakeFs::default()).is_empty());
}

#[test]
fn a_transcription_address_must_be_https() {
    for bad in ["http://api.example.com", "api.example.com", "https://"] {
        let mut s = good_settings();
        s.transcription.base_url = bad.into();
        let p = validate(&s, &store(HTTPS), &FakeFs::default());
        assert_eq!(p, vec![Problem::TranscriptionUrlInvalid], "{bad:?}");
    }
    for good in [
        "",
        "https://api.eu.example.com",
        " https://proxy.example.com/stt ",
    ] {
        let mut s = good_settings();
        s.transcription.base_url = good.into();
        assert!(
            validate(&s, &store(HTTPS), &FakeFs::default()).is_empty(),
            "{good:?}"
        );
    }
}

#[test]
fn a_transcription_language_that_is_not_a_code_is_an_error() {
    for bad in ["english", "PL", "p", "pl-PL", "p1"] {
        let mut s = good_settings();
        s.transcription.language = bad.into();
        let p = validate(&s, &store(HTTPS), &FakeFs::default());
        assert_eq!(p, vec![Problem::TranscriptionLanguageInvalid], "{bad:?}");
    }
    // Empty detects the language; spaces around a code are trimmed before sending.
    for good in ["", "pl", "eng", " en "] {
        let mut s = good_settings();
        s.transcription.language = good.into();
        assert!(
            validate(&s, &store(HTTPS), &FakeFs::default()).is_empty(),
            "{good:?}"
        );
    }
}

#[test]
fn a_recording_limit_outside_its_range_is_an_error() {
    for minutes in [0, 241, 1000] {
        let mut s = good_settings();
        s.max_recording_min = minutes;
        let p = validate(&s, &store(HTTPS), &FakeFs::default());
        assert_eq!(p, vec![Problem::MaxRecordingOutOfRange], "{minutes}");
        let held = s.recording_limit_min();
        assert!(scribehook_core::limits::RECORDING_MINUTES.contains(&held));
    }
}

#[test]
fn warn_must_exceed_block() {
    let mut s = good_settings();
    s.disk.warn_bytes = 300_000_000;
    s.disk.block = BlockMode::Fixed { bytes: 500_000_000 };
    let p = validate(&s, &store(HTTPS), &FakeFs::default());
    assert_eq!(
        p,
        vec![Problem::WarnNotAboveBlock {
            warn: 300_000_000,
            block: 500_000_000
        }]
    );
    s.disk.warn_bytes = 500_000_000;
    assert_eq!(
        validate(&s, &store(HTTPS), &FakeFs::default()),
        vec![Problem::WarnNotAboveBlock {
            warn: 500_000_000,
            block: 500_000_000
        }]
    );
    s.disk.warn_bytes = 500_000_001;
    assert!(validate(&s, &store(HTTPS), &FakeFs::default()).is_empty());
}

#[test]
fn neutral_and_blocked_only_means_no_preferred() {
    let mut s = good_settings();
    s.microphones = vec![mic(MicGroup::Neutral), mic(MicGroup::Blocked)];
    let p = validate(&s, &store(HTTPS), &FakeFs::default());
    assert_eq!(p, vec![Problem::NoPreferredMicrophone]);
}

#[test]
fn store_error_is_reported_once_not_as_missing() {
    let p = validate(&good_settings(), &FailingStore, &FakeFs::default());
    assert_eq!(p, vec![Problem::SecretStoreUnavailable]);
    assert_eq!(p[0].severity(), Severity::Error);
}

#[test]
fn severity_table_is_pinned() {
    use Problem::*;
    let warnings = [
        WebhookUrlInsecureHttp,
        DestinationUrlUnexpectedHost,
        WorkDirCloudSynced,
        ArchiveDirNetwork,
        ArchiveDirCloudSynced,
        ArchiveUnbounded,
    ];
    let errors = [
        SecretStoreUnavailable,
        ApiKeyMissing,
        TranscriptionLanguageInvalid,
        TranscriptionUrlInvalid,
        ActiveDestinationMissing,
        DuplicateDestinationId,
        WebhookUrlMissing,
        WebhookUrlInvalid,
        DestinationSecretMissing,
        NoPreferredMicrophone,
        MaxRecordingOutOfRange,
        WorkDirNotWritable,
        WorkDirNetwork,
        ArchiveDirNotWritable,
        WarnNotAboveBlock { warn: 1, block: 2 },
    ];
    for p in warnings {
        assert_eq!(p.severity(), Severity::Warning, "{p:?}");
    }
    for p in errors {
        assert_eq!(p.severity(), Severity::Error, "{p:?}");
    }
}

/// Regression guard: `Problem` variants must never carry string data.
#[test]
fn problems_never_contain_secrets() {
    for url in [
        "https://user:hunter2@example.com/hook",
        "http://user:hunter2@example.com/hook",
    ] {
        let m = store(url);
        m.put(
            &SecretKey::ApiKey(TranscriptionProvider::ElevenLabs),
            "hunter2",
        )
        .unwrap();
        let mut s = Settings::default();
        s.disk.warn_bytes = 1;
        let p = validate(&s, &m, &FakeFs::default());
        assert!(!p.is_empty());
        let dbg = format!("{p:?}");
        let json = serde_json::to_string(&p).unwrap();
        assert!(!dbg.contains("hunter2") && !json.contains("hunter2"));
    }
}

#[test]
fn has_errors_only_for_error_severity() {
    assert!(!has_errors(&[]));
    assert!(!has_errors(&[
        Problem::ArchiveUnbounded,
        Problem::WorkDirCloudSynced
    ]));
    assert!(has_errors(&[
        Problem::ArchiveUnbounded,
        Problem::ApiKeyMissing
    ]));
}

#[test]
fn serialized_codes_are_stable() {
    assert_eq!(
        serde_json::to_string(&Problem::ApiKeyMissing).unwrap(),
        "\"ApiKeyMissing\""
    );
    assert_eq!(
        serde_json::to_string(&Problem::WarnNotAboveBlock { warn: 1, block: 2 }).unwrap(),
        r#"{"WarnNotAboveBlock":{"warn":1,"block":2}}"#
    );
    for (p, s) in [
        (
            Problem::ActiveDestinationMissing,
            "ActiveDestinationMissing",
        ),
        (Problem::DuplicateDestinationId, "DuplicateDestinationId"),
        (
            Problem::DestinationUrlUnexpectedHost,
            "DestinationUrlUnexpectedHost",
        ),
        (
            Problem::DestinationSecretMissing,
            "DestinationSecretMissing",
        ),
    ] {
        assert_eq!(serde_json::to_string(&p).unwrap(), format!("\"{s}\""));
    }
    assert_eq!(
        serde_json::to_string(&Severity::Error).unwrap(),
        "\"Error\""
    );
    assert!(Severity::Error < Severity::Warning);
}

#[test]
fn webhook_url_edge_cases() {
    let cases: [(&str, Option<Problem>); 6] = [
        ("  https://example.com/h  ", None),
        ("HTTP://example.com", Some(Problem::WebhookUrlInsecureHttp)),
        ("https://", Some(Problem::WebhookUrlInvalid)),
        ("mailto:a@b.c", Some(Problem::WebhookUrlInvalid)),
        ("file:///C:/x", Some(Problem::WebhookUrlInvalid)),
        ("not a url", Some(Problem::WebhookUrlInvalid)),
    ];
    for (url, expected) in cases {
        let p = validate(&good_settings(), &store(url), &FakeFs::default());
        assert_eq!(p, expected.into_iter().collect::<Vec<_>>(), "{url:?}");
    }
}

fn with_dest(kind: DestinationKind, id: &str) -> Settings {
    let id = DestinationId::new(id).unwrap();
    let mut s = good_settings();
    s.destinations = vec![Destination::from_preset(id.clone(), kind, "D")];
    s.active_destination = id;
    s
}

fn store_for(id: &str, url: &str) -> MemoryStore {
    let m = MemoryStore::new();
    m.put(&SecretKey::ApiKey(TranscriptionProvider::ElevenLabs), "key")
        .unwrap();
    m.put(
        &SecretKey::DestinationUrl(DestinationId::new(id).unwrap()),
        url,
    )
    .unwrap();
    m
}

#[test]
fn missing_active_destination_is_error() {
    let mut s = good_settings();
    s.active_destination = DestinationId::new("gone").unwrap();
    let p = validate(&s, &store(HTTPS), &FakeFs::default());
    assert_eq!(p, vec![Problem::ActiveDestinationMissing]);
    assert_eq!(p[0].severity(), Severity::Error);
    // URL checks are skipped, even with no URL stored.
    let p = validate(&s, &MemoryStore::new(), &FakeFs::default());
    assert_eq!(
        p,
        vec![Problem::ApiKeyMissing, Problem::ActiveDestinationMissing]
    );
}

#[test]
fn duplicate_destination_ids_are_error() {
    let mut s = good_settings();
    let d = s.destinations[0].clone();
    s.destinations.push(d);
    let p = validate(&s, &store(HTTPS), &FakeFs::default());
    assert_eq!(p, vec![Problem::DuplicateDestinationId]);
    assert_eq!(p[0].severity(), Severity::Error);
}

#[test]
fn zapier_kind_with_make_url_warns() {
    let s = with_dest(DestinationKind::Zapier, "zap-1");
    let m = store_for("zap-1", "https://hook.eu2.make.com/abc");
    let p = validate(&s, &m, &FakeFs::default());
    assert_eq!(p, vec![Problem::DestinationUrlUnexpectedHost]);
    assert_eq!(p[0].severity(), Severity::Warning);
    let m = store_for("zap-1", "https://hooks.zapier.com/hooks/catch/1/2");
    assert!(validate(&s, &m, &FakeFs::default()).is_empty());
    // Invalid URLs do not also warn about the host.
    let m = store_for("zap-1", "not a url");
    assert_eq!(
        validate(&s, &m, &FakeFs::default()),
        vec![Problem::WebhookUrlInvalid]
    );
}

#[test]
fn header_token_without_secret_is_error() {
    let mut s = with_dest(DestinationKind::Make, "make-1");
    s.destinations[0].auth = AuthMode::HeaderToken {
        header: "x-make-apikey".into(),
    };
    let m = store_for("make-1", "https://hook.eu2.make.com/abc");
    let p = validate(&s, &m, &FakeFs::default());
    assert_eq!(p, vec![Problem::DestinationSecretMissing]);
    assert_eq!(p[0].severity(), Severity::Error);
    let key = SecretKey::DestinationSecret(DestinationId::new("make-1").unwrap());
    m.put(&key, "  ").unwrap();
    assert_eq!(
        validate(&s, &m, &FakeFs::default()),
        vec![Problem::DestinationSecretMissing]
    );
    m.put(&key, "tok").unwrap();
    assert!(validate(&s, &m, &FakeFs::default()).is_empty());
    // Hmac and None never require a secret.
    s.destinations[0].auth = AuthMode::Hmac;
    m.delete(&key).unwrap();
    assert!(validate(&s, &m, &FakeFs::default()).is_empty());
}

#[test]
fn url_secret_is_per_active_destination() {
    // A URL stored only under another destination does not satisfy the active one.
    let s = with_dest(DestinationKind::Generic, "other");
    let p = validate(&s, &store(HTTPS), &FakeFs::default());
    assert_eq!(p, vec![Problem::WebhookUrlMissing]);
}

struct FailsOnDestinationSecret(MemoryStore);

impl SecretStore for FailsOnDestinationSecret {
    fn get(&self, k: &SecretKey) -> Result<Option<String>, SecretError> {
        match k {
            SecretKey::DestinationSecret(_) => Err(SecretError::Store("platform_failure")),
            _ => self.0.get(k),
        }
    }
    fn put(&self, k: &SecretKey, v: &str) -> Result<(), SecretError> {
        self.0.put(k, v)
    }
    fn delete(&self, k: &SecretKey) -> Result<(), SecretError> {
        self.0.delete(k)
    }
}

#[test]
fn destination_secret_store_error_is_not_reported_as_missing() {
    let mut s = with_dest(DestinationKind::Make, "make-1");
    s.destinations[0].auth = AuthMode::HeaderToken {
        header: "x-make-apikey".into(),
    };
    let store = FailsOnDestinationSecret(store_for("make-1", "https://hook.make.com/abc"));
    let p = validate(&s, &store, &FakeFs::default());
    assert_eq!(p, vec![Problem::SecretStoreUnavailable]);
}
