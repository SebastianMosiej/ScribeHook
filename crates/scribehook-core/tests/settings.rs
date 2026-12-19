use scribehook_core::settings::*;
use std::path::PathBuf;

#[test]
fn defaults_match_spec() {
    let s = Settings::default();
    assert_eq!(s.schema_version, 1);
    assert_eq!(s.hotkey, "Ctrl+Alt+R");
    assert_eq!(s.transcription_language, "pl");
    assert_eq!(s.model_id, "scribe_v1");
    assert_eq!(s.source, "windows-scribehook");
    assert!(!s.tag_audio_events);
    assert_eq!(s.quality, Quality::Khz16);
    assert_eq!(s.max_recording_min, 30);
    assert!(s.archive.enabled);
    assert_eq!(s.archive.max_days, 30);
    assert_eq!(s.archive.max_entries, 500);
    assert_eq!(s.disk.warn_bytes, 2_000_000_000);
    assert_eq!(s.disk.block, BlockMode::Fixed { bytes: 500_000_000 });
    assert_eq!(s.failed_reminder_days, 7);
    assert_eq!(
        s.failed_reminder_days,
        scribehook_core::retention::FAILED_REMINDER_DAYS
    );
    assert!(!s.autostart);
    assert!(s.start_minimized);
    assert!(s.close_to_tray);
    assert!(!s.notify_on_success);
    assert!(s.notify_on_start);
    assert_eq!(s.ui_language, UiLanguage::En);
}

#[test]
fn missing_file_loads_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let s = load(&dir.path().join("settings.json")).unwrap();
    assert_eq!(s, Settings::default());
}

#[test]
fn save_then_load_roundtrips() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut s = Settings {
        hotkey: "F13".into(),
        quality: Quality::Khz48,
        work_dir: Some(PathBuf::from("D:\\work")),
        ui_language: UiLanguage::Pl,
        ..Settings::default()
    };
    s.disk.block = BlockMode::FromLimit;
    s.microphones.push(MicEntry {
        id: "{0.0.1}.abc".into(),
        last_name: "Ünicode USB Mic".into(),
        group: MicGroup::Preferred,
    });
    s.windows.insert(
        "main".into(),
        WindowPlacement {
            x: -10,
            y: 20,
            w: 800,
            h: 600,
            monitor: "DISPLAY1".into(),
        },
    );
    save(&path, &s).unwrap();
    assert_eq!(load(&path).unwrap(), s);
}

#[test]
fn save_is_atomic_no_tmp_left() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    save(&path, &Settings::default()).unwrap();
    save(&path, &Settings::default()).unwrap();
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["settings.json".to_string()]);
}

#[test]
fn unknown_fields_are_ignored_and_missing_fields_defaulted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, r#"{"schema_version":1,"hotkey":"F13","future":1}"#).unwrap();
    let s = load(&path).unwrap();
    let expected = Settings {
        hotkey: "F13".into(),
        ..Settings::default()
    };
    assert_eq!(s, expected);
}

#[test]
fn quality_rates() {
    assert_eq!(Quality::Khz16.sample_rate(), 16000);
    assert_eq!(Quality::Khz24.sample_rate(), 24000);
    assert_eq!(Quality::Khz48.sample_rate(), 48000);
    assert_eq!(Quality::Khz16.bytes_per_min(), 1_920_000);
    assert_eq!(Quality::Khz24.bytes_per_min(), 2_880_000);
    assert_eq!(Quality::Khz48.bytes_per_min(), 5_760_000);
}

#[test]
fn empty_file_loads_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, "  \n").unwrap();
    assert_eq!(load(&path).unwrap(), Settings::default());
    std::fs::write(&path, "").unwrap();
    assert_eq!(load(&path).unwrap(), Settings::default());
}

#[test]
fn truncated_json_is_err_in_strict_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, r#"{"schema_version":1,"hotk"#).unwrap();
    assert!(matches!(load(&path), Err(SettingsError::Json(_))));
}

#[test]
fn load_or_recover_backs_up_corrupt_file_and_returns_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let bad = br#"{"schema_version":1,"hotk"#;
    std::fs::write(&path, bad).unwrap();
    let (s, backup) = load_or_recover(&path).unwrap();
    assert_eq!(s, Settings::default());
    let backup = backup.expect("backup path");
    assert_eq!(backup.parent(), path.parent());
    let name = backup.file_name().unwrap().to_string_lossy().into_owned();
    let suffix = name.strip_prefix("settings.json.corrupt-").expect(&name);
    assert_eq!(suffix.len(), 15);
    assert_eq!(suffix.as_bytes()[8], b'-');
    assert!(
        suffix
            .chars()
            .filter(|c| *c != '-')
            .all(|c| c.is_ascii_digit())
    );
    assert_eq!(std::fs::read(&backup).unwrap(), bad);
    assert!(!path.exists());
}

#[test]
fn load_or_recover_ok_file_returns_none() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let missing = load_or_recover(&path).unwrap();
    assert_eq!(missing, (Settings::default(), None));
    let s = Settings {
        hotkey: "F13".into(),
        ..Settings::default()
    };
    save(&path, &s).unwrap();
    assert_eq!(load_or_recover(&path).unwrap(), (s, None));
}

#[test]
fn failed_save_removes_tmp_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::create_dir(&path).unwrap(); // rename onto a directory fails
    assert!(save(&path, &Settings::default()).is_err());
    let tmp = dir.path().join("settings.json.tmp");
    assert!(!tmp.exists());
}

#[test]
fn settings_path_is_settings_json_under_data_root() {
    let p = scribehook_core::settings::settings_path();
    assert!(p.ends_with("settings.json"));
    assert!(p.starts_with(scribehook_core::settings::data_root()));
}

#[test]
fn archive_root_follows_enabled_and_dir() {
    let mut a = ArchiveSettings::default();
    assert_eq!(
        a.root(),
        Some(scribehook_core::paths::default_archive_dir())
    );
    a.dir = Some(PathBuf::from("D:/notes"));
    assert_eq!(a.root(), Some(PathBuf::from("D:/notes")));
    a.enabled = false;
    assert_eq!(a.root(), None);
}

#[test]
fn archive_effective_dir_ignores_enabled() {
    let mut a = ArchiveSettings {
        enabled: false,
        ..ArchiveSettings::default()
    };
    assert_eq!(
        a.effective_dir(),
        scribehook_core::paths::default_archive_dir()
    );
    a.dir = Some(PathBuf::from("D:/notes"));
    assert_eq!(a.effective_dir(), PathBuf::from("D:/notes"));
}

#[test]
fn old_settings_without_main_tab_default_to_status() {
    let s: Settings = serde_json::from_str(r#"{"schema_version":1}"#).unwrap();
    assert_eq!(s.main_tab, MainTab::Status);
    assert_eq!(Settings::default().main_tab, MainTab::Status);
}

#[test]
fn old_settings_keep_the_start_notice() {
    let s: Settings = serde_json::from_str(r#"{"schema_version":1}"#).unwrap();
    assert!(s.notify_on_start);
}

#[test]
fn main_tab_roundtrips_as_snake_case() {
    let s = Settings {
        main_tab: MainTab::Destinations,
        ..Settings::default()
    };
    let json = serde_json::to_string(&s).unwrap();
    assert!(json.contains(r#""main_tab":"destinations""#));
    assert_eq!(
        serde_json::from_str::<Settings>(&json).unwrap().main_tab,
        MainTab::Destinations
    );
}

#[test]
fn window_keys_are_distinct() {
    let keys = [WIN_WIDGET, WIN_MAIN, WIN_MISSING_MIC];
    let set: std::collections::BTreeSet<_> = keys.iter().collect();
    assert_eq!(set.len(), keys.len());
}
