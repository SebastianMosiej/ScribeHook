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
    assert!(!s.autostart);
    assert!(s.start_minimized);
    assert!(s.close_to_tray);
    assert!(!s.notify_on_success);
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
