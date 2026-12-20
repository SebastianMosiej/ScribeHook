//! Pure microphone selection by stable endpoint id (no COM, no I/O). A name only lets
//! the missing-microphone window offer a device that may be a preferred one back under a
//! new id (a USB headset without a serial number in another port or dock): many devices
//! share a generic name, so it is never used unasked.

use super::devices::DeviceInfo;
use crate::settings::{MicEntry, MicGroup};

/// Outcome of microphone selection. Neutral and Blocked devices are never auto-selected;
/// unknown ids are reported as Neutral.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// A preferred device is connected: record from it.
    Use(DeviceInfo),
    /// No preferred device is connected: recording must not start. Lists every connected
    /// device (in `connected` order) with its group, and `same_name`: one with the name
    /// of a preferred microphone that is not connected (see [`same_name`]), to offer.
    NoPreferred {
        connected: Vec<(DeviceInfo, MicGroup)>,
        same_name: Option<DeviceInfo>,
    },
}

/// Group of `id`, matching by id only. If an id appears more than once in `mics`,
/// the FIRST entry's group counts. Unknown ids are `Neutral`.
fn group_of(mics: &[MicEntry], id: &str) -> MicGroup {
    mics.iter()
        .find(|m| m.id == id)
        .map_or(MicGroup::Neutral, |m| m.group)
}

/// The connected device that may be `entry`'s device back under a new endpoint id:
/// `entry` has a name, its own id is not connected, exactly one connected device has that
/// name, and the user has not put that device in a group yet (it is `Neutral`). It may
/// as well be another device with the same generic name ("Microphone (USB Audio
/// Device)"), so it is only offered.
fn same_name<'a>(
    mics: &[MicEntry],
    entry: &MicEntry,
    connected: &'a [DeviceInfo],
) -> Option<&'a DeviceInfo> {
    let name = entry.last_name.as_str();
    if name.is_empty() || connected.iter().any(|d| d.id == entry.id) {
        return None;
    }
    let mut named = connected.iter().filter(|d| d.name == name);
    let device = named.next()?;
    (named.next().is_none() && group_of(mics, &device.id) == MicGroup::Neutral).then_some(device)
}

/// Picks the first `Preferred` entry (in `mics` order) that is connected. Neutral and
/// Blocked devices are never selected. With none connected, the first Preferred entry's
/// [`same_name`] device, if any, is named for the user to confirm.
pub fn select_device(mics: &[MicEntry], connected: &[DeviceInfo]) -> Selection {
    // Duplicate-tolerant: only the first entry per id decides its group, so a later
    // duplicate with a different group is skipped.
    let preferred = || {
        mics.iter()
            .filter(|m| group_of(mics, &m.id) == MicGroup::Preferred)
    };
    for m in preferred() {
        if let Some(d) = connected.iter().find(|d| d.id == m.id) {
            return Selection::Use(d.clone());
        }
    }
    let same_name = preferred()
        .find_map(|m| same_name(mics, m, connected))
        .cloned();
    Selection::NoPreferred {
        connected: connected
            .iter()
            .map(|d| (d.clone(), group_of(mics, &d.id)))
            .collect(),
        same_name,
    }
}

/// Refreshes `last_name` (only for a non-empty, different name) and appends unseen
/// devices as `Neutral`, in `connected` order, also one with a known name: only the user
/// makes a device Preferred. Never reorders or removes entries.
pub fn merge_known(mics: &mut Vec<MicEntry>, connected: &[DeviceInfo]) {
    for (i, d) in connected.iter().enumerate() {
        // A repeated id in `connected` is ignored: the first occurrence wins.
        if connected[..i].iter().any(|p| p.id == d.id) {
            continue;
        }
        match mics.iter_mut().find(|m| m.id == d.id) {
            Some(m) => {
                if !d.name.is_empty() && m.last_name != d.name {
                    m.last_name = d.name.clone();
                }
            }
            None => mics.push(MicEntry {
                id: d.id.clone(),
                last_name: d.name.clone(),
                group: MicGroup::Neutral,
            }),
        }
    }
}
