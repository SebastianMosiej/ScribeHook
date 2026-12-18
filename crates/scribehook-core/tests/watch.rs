use scribehook_core::audio::watch::{DeviceChange, DeviceWatcher};
use std::time::Duration;

/// Real hardware: unplug and replug a USB microphone within 15 s.
#[test]
#[ignore]
fn device_watcher_smoke() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let _w = DeviceWatcher::start(tx).unwrap();
    let ev = rx.recv_timeout(Duration::from_secs(15)).unwrap();
    println!("{ev:?}");
    assert!(matches!(
        ev,
        DeviceChange::Added(_)
            | DeviceChange::Removed(_)
            | DeviceChange::StateChanged(_)
            | DeviceChange::DefaultChanged
    ));
}

#[test]
fn device_watcher_starts_and_stops() {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let w = DeviceWatcher::start(tx).expect("watcher starts");
    drop(w);
}
