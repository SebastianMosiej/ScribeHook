use scribehook_core::audio::level::{FLOOR_DBFS, LevelMonitor, peak_dbfs};
use scribehook_core::audio::list_input_devices;
use std::time::Duration;

#[test]
fn peak_dbfs_full_scale_is_zero() {
    assert!(peak_dbfs(&[0.1, -1.0, 0.3]).abs() < 1e-6);
    assert!(peak_dbfs(&[1.0]).abs() < 1e-6);
}

#[test]
fn peak_dbfs_half_is_minus_6() {
    assert!((peak_dbfs(&[0.5, -0.25]) - (-6.0206)).abs() < 0.01);
}

#[test]
fn peak_dbfs_silence_is_floor() {
    assert_eq!(peak_dbfs(&[0.0; 64]), FLOOR_DBFS);
    assert_eq!(peak_dbfs(&[]), FLOOR_DBFS);
    assert_eq!(
        peak_dbfs(&[1e-9]),
        FLOOR_DBFS,
        "below the floor clamps to it"
    );
}

#[test]
fn peak_dbfs_ignores_non_finite() {
    let v = peak_dbfs(&[f32::NAN, 0.5, f32::INFINITY, f32::NEG_INFINITY]);
    assert!((v - (-6.0206)).abs() < 0.01);
    assert_eq!(peak_dbfs(&[f32::NAN]), FLOOR_DBFS);
}

#[test]
fn level_monitor_with_no_devices_reports_nothing() {
    let m = LevelMonitor::start(Vec::new());
    assert!(m.levels().is_empty());
}

#[test]
fn level_monitor_unknown_device_reports_none() {
    let m = LevelMonitor::start(vec!["not-a-device".into()]);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(m.levels().get("not-a-device"), Some(&None));
}

/// Real hardware: with microphones connected, at least one shows a level.
#[test]
#[ignore]
fn level_monitor_smoke() {
    let ids: Vec<String> = list_input_devices()
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .collect();
    let m = LevelMonitor::start(ids.clone());
    std::thread::sleep(Duration::from_secs(2));
    let levels = m.levels();
    for id in &ids {
        println!("{:?}", levels.get(id));
    }
    assert!(levels.values().any(Option::is_some));
}
