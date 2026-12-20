use scribehook_core::settings::*;
use std::path::PathBuf;

#[test]
fn defaults_match_spec() {
    let s = Settings::default();
    assert_eq!(s.schema_version, SCHEMA_VERSION);
    assert_eq!(s.hotkey, "Ctrl+Alt+R");
    assert_eq!(s.transcription.language, "", "detected per note");
    assert_eq!(s.transcription.model, "scribe_v1");
    assert_eq!(s.source, "windows-scribehook");
    assert!(!s.transcription.tag_audio_events);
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
    assert_eq!(s.ui_language, UiLanguage::tag("en"));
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
        ui_language: UiLanguage::tag("pl"),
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
    let loaded = load_or_recover(&path).unwrap();
    assert_eq!(loaded.settings, Settings::default());
    let backup = loaded.moved_aside.expect("backup path");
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
    assert_eq!(missing, Loaded::from(Settings::default()));
    let s = Settings {
        hotkey: "F13".into(),
        ..Settings::default()
    };
    save(&path, &s).unwrap();
    assert_eq!(load_or_recover(&path).unwrap(), Loaded::from(s));
}

/// The defaults as JSON, with `edit` applied, written to `path`.
fn write_edited(path: &std::path::Path, edit: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut v = serde_json::to_value(Settings::default()).unwrap();
    edit(&mut v);
    let text = serde_json::to_string(&v).unwrap();
    std::fs::write(path, &text).unwrap();
    text
}

#[test]
fn a_value_this_version_does_not_know_keeps_its_default_and_the_rest_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let text = write_edited(&path, |v| {
        v["hotkey"] = "Ctrl+Alt+F9".into();
        v["quality"] = "khz96".into();
        v["disk"]["warn_bytes"] = 7_000_000_000u64.into();
        v["disk"]["block"] = serde_json::json!({ "mode": "smart" });
    });
    let loaded = load_or_recover(&path).unwrap();
    assert_eq!(loaded.settings.hotkey, "Ctrl+Alt+F9");
    assert_eq!(loaded.settings.quality, Quality::default());
    assert_eq!(loaded.settings.disk.warn_bytes, 7_000_000_000);
    assert_eq!(loaded.settings.disk.block, Settings::default().disk.block);
    assert_eq!(loaded.skipped, vec!["disk.block", "quality"]);
    assert_eq!(loaded.moved_aside, None);
    assert_eq!(loaded.newer, None);
    // The file stays; a copy keeps what the next save drops.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let copy = loaded.copy.expect("a copy");
    assert!(copy.to_string_lossy().contains("settings.json.corrupt-"));
    assert_eq!(std::fs::read_to_string(copy).unwrap(), text);
}

#[test]
fn a_file_with_skipped_values_is_copied_once_while_it_stays_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    write_edited(&path, |v| v["quality"] = "khz96".into());
    let first = load_or_recover(&path).unwrap().copy.expect("a copy");
    // The next start finds the same file: the copy it kept already is named.
    assert_eq!(load_or_recover(&path).unwrap().copy, Some(first.clone()));
    let copies = |dir: &std::path::Path| {
        std::fs::read_dir(dir)
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().contains(".corrupt-")
            })
            .count()
    };
    assert_eq!(copies(dir.path()), 1);
    // A changed file is copied again (a second later: the stamp has seconds).
    std::thread::sleep(std::time::Duration::from_millis(1100));
    write_edited(&path, |v| v["quality"] = "khz192".into());
    let second = load_or_recover(&path).unwrap().copy.expect("a new copy");
    assert_ne!(second, first);
    assert_eq!(copies(dir.path()), 2);
}

#[test]
fn a_copy_that_cannot_be_made_still_leaves_the_settings_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    write_edited(&path, |v| {
        v["hotkey"] = "Ctrl+Alt+F9".into();
        v["quality"] = "khz96".into();
    });
    // A directory where the copy would go: writing it fails.
    let mut name = path.file_name().unwrap().to_owned();
    name.push(".corrupt-");
    let blocker = dir.path().join(format!(
        "{}{}",
        name.to_string_lossy(),
        chrono::Utc::now().format("%Y%m%d-%H%M%S")
    ));
    std::fs::create_dir(&blocker).unwrap();
    let next = dir.path().join(format!(
        "{}{}",
        name.to_string_lossy(),
        (chrono::Utc::now() + chrono::Duration::seconds(1)).format("%Y%m%d-%H%M%S")
    ));
    std::fs::create_dir(&next).unwrap();
    let loaded = load_or_recover(&path).unwrap();
    assert_eq!(loaded.settings.hotkey, "Ctrl+Alt+F9");
    assert_eq!(loaded.skipped, vec!["quality"]);
    assert_eq!(loaded.copy, None);
}

#[test]
fn a_destination_of_an_unknown_kind_is_left_out_and_the_others_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    write_edited(&path, |v| {
        let mut other = v["destinations"][0].clone();
        other["id"] = "chat".into();
        other["kind"] = "chat_app".into();
        v["destinations"].as_array_mut().unwrap().push(other);
    });
    let loaded = load_or_recover(&path).unwrap();
    assert_eq!(
        loaded.settings.destinations,
        Settings::default().destinations
    );
    assert_eq!(loaded.skipped, vec!["destinations[1]"]);
}

#[test]
fn settings_of_a_newer_version_are_read_as_far_as_understood_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let text = write_edited(&path, |v| {
        v["schema_version"] = (SCHEMA_VERSION + 1).into();
        v["hotkey"] = "Ctrl+Alt+F9".into();
        v["quality"] = "khz96".into();
    });
    let loaded = load_or_recover(&path).unwrap();
    assert_eq!(loaded.newer, Some(SCHEMA_VERSION + 1));
    assert_eq!(loaded.settings.hotkey, "Ctrl+Alt+F9");
    assert_eq!(loaded.skipped, vec!["quality"]);
    // Not to be saved over, so no copy is needed.
    assert_eq!(loaded.copy, None);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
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

#[test]
fn ui_language_is_stored_as_written_so_a_newer_language_survives() {
    for (json, system) in [
        ("\"system\"", true),
        ("\"pl\"", false),
        ("\"en\"", false),
        ("\"de\"", false),
    ] {
        let l: UiLanguage = serde_json::from_str(json).unwrap();
        assert_eq!(l.is_system(), system, "{json}");
        assert_eq!(serde_json::to_string(&l).unwrap(), json, "kept as written");
    }
}

#[test]
fn the_give_up_window_is_held_to_its_range() {
    let hours = |h: u32| {
        Settings {
            give_up_after_hours: h,
            ..Settings::default()
        }
        .give_up_after()
        .as_secs()
            / 3600
    };
    assert_eq!(Settings::default().give_up_after().as_secs(), 24 * 3600);
    assert_eq!(hours(0), 1, "never at once");
    assert_eq!(hours(6), 6);
    assert_eq!(hours(100_000), 168, "never endless");
}

#[test]
fn a_first_version_file_moves_its_transcription_settings_into_their_block() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{"schema_version":1,"model_id":"scribe_x","transcription_language":"de","tag_audio_events":true,"hotkey":"F13"}"#,
    )
    .unwrap();
    let loaded = read(&path).unwrap();
    assert!(loaded.skipped.is_empty() && loaded.newer.is_none());
    let s = loaded.settings;
    assert_eq!(s.schema_version, 2);
    assert_eq!(s.hotkey, "F13");
    assert_eq!(
        s.transcription,
        TranscriptionSettings {
            provider: TranscriptionProvider::ElevenLabs,
            model: "scribe_x".into(),
            language: "de".into(),
            base_url: String::new(),
            tag_audio_events: true,
        }
    );
    let saved = serde_json::to_value(&s).unwrap();
    assert_eq!(saved["transcription"]["provider"], "elevenlabs");
    assert!(
        saved.get("model_id").is_none(),
        "nothing left at the top level"
    );
}
