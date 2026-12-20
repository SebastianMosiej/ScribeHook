//! Pure microphone selection by stable endpoint id (no COM, no I/O). A name is used only
//! to recognise a known device that Windows gave a new id (a USB headset without a
//! serial number in another port or dock).

use super::devices::DeviceInfo;
use crate::settings::{MicEntry, MicGroup};

/// Outcome of microphone selection. Neutral and Blocked devices are never auto-selected;
/// unknown ids are reported as Neutral.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// A preferred device is connected: record from it.
    Use(DeviceInfo),
    /// No preferred device is connected: recording must not start. Lists every connected
    /// device (in `connected` order) with its group.
    NoPreferred {
        connected: Vec<(DeviceInfo, MicGroup)>,
    },
}

/// Group of `id`, matching by id only. If an id appears more than once in `mics`,
/// the FIRST entry's group counts. Unknown ids are `Neutral`.
fn group_of(mics: &[MicEntry], id: &str) -> MicGroup {
    mics.iter()
        .find(|m| m.id == id)
        .map_or(MicGroup::Neutral, |m| m.group)
}

/// The connected device that is `entry`'s device back under a new endpoint id: `entry`
/// has a name and is the only entry with it, its own id is not connected, exactly one
/// connected device has that name, and that device's id is not known yet. Anything less
/// certain is not a match: two identical headsets keep their own ids and groups.
fn same_device_new_id<'a>(
    mics: &[MicEntry],
    entry: &MicEntry,
    connected: &'a [DeviceInfo],
) -> Option<&'a DeviceInfo> {
    let name = entry.last_name.as_str();
    if name.is_empty()
        || mics.iter().filter(|m| m.last_name == name).count() != 1
        || connected.iter().any(|d| d.id == entry.id)
    {
        return None;
    }
    let mut named = connected.iter().filter(|d| d.name == name);
    let device = named.next()?;
    let unknown = !mics.iter().any(|m| m.id == device.id);
    (named.next().is_none() && unknown).then_some(device)
}

/// Picks the first `Preferred` entry (in `mics` order) that is connected. Neutral and
/// Blocked devices are never selected. With none connected, a Preferred entry's device
/// back under a new id ([`same_device_new_id`]) is used, in the same order.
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
    for m in preferred() {
        if let Some(d) = same_device_new_id(mics, m, connected) {
            tracing::info!("preferred microphone recognised under a new id by its name");
            return Selection::Use(d.clone());
        }
    }
    Selection::NoPreferred {
        connected: connected
            .iter()
            .map(|d| (d.clone(), group_of(mics, &d.id)))
            .collect(),
    }
}

/// Refreshes `last_name` (only for a non-empty, different name) and appends unseen
/// devices as `Neutral`, in `connected` order. A known device back under a new id
/// ([`same_device_new_id`]) is added right after its entry, in its group, so it keeps
/// its place in the priority order. Never reorders or removes entries.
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
            None => {
                let back = mics
                    .iter()
                    .position(|m| same_device_new_id(mics, m, connected) == Some(d));
                let entry = MicEntry {
                    id: d.id.clone(),
                    last_name: d.name.clone(),
                    group: back.map_or(MicGroup::Neutral, |i| mics[i].group),
                };
                match back {
                    Some(i) => mics.insert(i + 1, entry),
                    None => mics.push(entry),
                }
            }
        }
    }
}
