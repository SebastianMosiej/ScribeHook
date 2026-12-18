use scribehook_core::audio::{
    DeviceInfo, Selection, list_input_devices, merge_known, select_device,
};
use scribehook_core::settings::{MicEntry, MicGroup};

fn mic(id: &str, name: &str, group: MicGroup) -> MicEntry {
    MicEntry {
        id: id.into(),
        last_name: name.into(),
        group,
    }
}

fn dev(id: &str, name: &str) -> DeviceInfo {
    DeviceInfo {
        id: id.into(),
        name: name.into(),
    }
}

#[test]
fn first_connected_preferred_wins() {
    let mics = [
        mic("A", "a", MicGroup::Preferred),
        mic("B", "b", MicGroup::Preferred),
    ];
    let connected = [dev("B", "b"), dev("C", "c")];
    assert_eq!(
        select_device(&mics, &connected),
        Selection::Use(dev("B", "b"))
    );
}

#[test]
fn preferred_order_beats_connected_order() {
    let mics = [
        mic("A", "a", MicGroup::Preferred),
        mic("B", "b", MicGroup::Preferred),
    ];
    let connected = [dev("B", "b"), dev("A", "a")];
    assert_eq!(
        select_device(&mics, &connected),
        Selection::Use(dev("A", "a"))
    );
}

#[test]
fn blocked_never_used() {
    let mics = [mic("A", "a", MicGroup::Blocked)];
    let connected = [dev("A", "a")];
    assert_eq!(
        select_device(&mics, &connected),
        Selection::NoPreferred {
            connected: vec![(dev("A", "a"), MicGroup::Blocked)]
        }
    );
}

#[test]
fn neutral_never_auto_used() {
    let mics = [mic("A", "a", MicGroup::Neutral)];
    let connected = [dev("A", "a")];
    assert_eq!(
        select_device(&mics, &connected),
        Selection::NoPreferred {
            connected: vec![(dev("A", "a"), MicGroup::Neutral)]
        }
    );
}

#[test]
fn unknown_device_reported_neutral() {
    let connected = [dev("Z", "z"), dev("Y", "y")];
    assert_eq!(
        select_device(&[], &connected),
        Selection::NoPreferred {
            connected: vec![
                (dev("Z", "z"), MicGroup::Neutral),
                (dev("Y", "y"), MicGroup::Neutral)
            ]
        }
    );
}

#[test]
fn matching_is_by_id_not_name() {
    let mics = [mic("A", "Same Name", MicGroup::Preferred)];
    let connected = [dev("OTHER", "Same Name")];
    assert!(matches!(
        select_device(&mics, &connected),
        Selection::NoPreferred { .. }
    ));
}

#[test]
fn duplicate_entry_first_wins() {
    let mics = [
        mic("A", "a", MicGroup::Blocked),
        mic("A", "a", MicGroup::Preferred),
    ];
    let connected = [dev("A", "a")];
    assert_eq!(
        select_device(&mics, &connected),
        Selection::NoPreferred {
            connected: vec![(dev("A", "a"), MicGroup::Blocked)]
        }
    );
}

#[test]
fn merge_adds_new_as_neutral_and_updates_names() {
    let mut mics = vec![
        mic("A", "old", MicGroup::Preferred),
        mic("B", "keep", MicGroup::Blocked),
    ];
    let connected = [
        dev("C", "new"),
        dev("A", "renamed"),
        dev("B", ""),
        dev("D", "d"),
    ];
    merge_known(&mut mics, &connected);
    assert_eq!(
        mics,
        vec![
            mic("A", "renamed", MicGroup::Preferred),
            mic("B", "keep", MicGroup::Blocked),
            mic("C", "new", MicGroup::Neutral),
            mic("D", "d", MicGroup::Neutral),
        ]
    );
}

#[test]
fn merge_ignores_duplicate_in_connected() {
    let mut mics = Vec::new();
    merge_known(&mut mics, &[dev("A", "a"), dev("A", "a2")]);
    assert_eq!(mics, vec![mic("A", "a", MicGroup::Neutral)]);
}

#[test]
fn merge_refreshes_only_first_duplicate_entry() {
    let mut mics = vec![
        mic("A", "x", MicGroup::Preferred),
        mic("A", "y", MicGroup::Blocked),
    ];
    merge_known(&mut mics, &[dev("A", "new")]);
    assert_eq!(
        mics,
        vec![
            mic("A", "new", MicGroup::Preferred),
            mic("A", "y", MicGroup::Blocked)
        ]
    );
}

#[test]
fn merge_appends_new_device_with_empty_name() {
    let mut mics = Vec::new();
    merge_known(&mut mics, &[dev("A", "")]);
    assert_eq!(mics, vec![mic("A", "", MicGroup::Neutral)]);
}

#[test]
fn select_with_no_mics_and_no_devices() {
    assert_eq!(
        select_device(&[], &[]),
        Selection::NoPreferred { connected: vec![] }
    );
}

#[test]
#[ignore = "needs real audio hardware; enumerates only"]
fn list_devices_smoke() {
    let devices = list_input_devices().expect("enumeration");
    let mut ids = std::collections::HashSet::new();
    for d in &devices {
        assert!(!d.id.is_empty());
        assert!(ids.insert(d.id.clone()), "duplicate id");
    }
    println!("{} active capture device(s)", devices.len());
}
