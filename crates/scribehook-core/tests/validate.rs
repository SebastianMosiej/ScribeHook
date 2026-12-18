use scribehook_core::paths::{FsProbe, default_archive_dir, default_work_dir};
use scribehook_core::secrets::{MemoryStore, SecretError, SecretKey, SecretStore};
use scribehook_core::settings::{BlockMode, MicEntry, MicGroup, Settings};
use scribehook_core::validate::{Problem, Severity, has_errors, validate};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct FakeFs {
    network: HashSet<PathBuf>,
    cloud: HashSet<PathBuf>,
    unwritable: HashSet<PathBuf>,
}

impl FsProbe for FakeFs {
    fn is_network(&self, p: &Path) -> bool {
        self.network.contains(p)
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
    fn get(&self, _k: SecretKey) -> Result<Option<String>, SecretError> {
        Err(SecretError::Store("platform_failure"))
    }
    fn put(&self, _k: SecretKey, _v: &str) -> Result<(), SecretError> {
        Err(SecretError::Store("platform_failure"))
    }
    fn delete(&self, _k: SecretKey) -> Result<(), SecretError> {
        Err(SecretError::Store("platform_failure"))
    }
}

fn store(url: &str) -> MemoryStore {
    let m = MemoryStore::new();
    m.put(SecretKey::ElevenLabsApiKey, "key").unwrap();
    m.put(SecretKey::WebhookUrl, url).unwrap();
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
    m.put(SecretKey::ElevenLabsApiKey, "  \t").unwrap();
    m.put(SecretKey::WebhookUrl, " \n").unwrap();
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
fn max_recording_zero_is_error() {
    let mut s = good_settings();
    s.max_recording_min = 0;
    let p = validate(&s, &store(HTTPS), &FakeFs::default());
    assert_eq!(p, vec![Problem::MaxRecordingZero]);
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
        WorkDirCloudSynced,
        ArchiveDirNetwork,
        ArchiveDirCloudSynced,
        ArchiveUnbounded,
    ];
    let errors = [
        SecretStoreUnavailable,
        ApiKeyMissing,
        WebhookUrlMissing,
        WebhookUrlInvalid,
        NoPreferredMicrophone,
        MaxRecordingZero,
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
        m.put(SecretKey::ElevenLabsApiKey, "hunter2").unwrap();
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
