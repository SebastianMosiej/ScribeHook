//! Pure microphone selection by stable endpoint id (no COM, no I/O).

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

/// Picks the first `Preferred` entry (in `mics` order) that is connected. Neutral and
/// Blocked devices are never selected.
pub fn select_device(mics: &[MicEntry], connected: &[DeviceInfo]) -> Selection {
    for m in mics {
        // Duplicate-tolerant: only the first entry per id decides its group, so a later
        // duplicate with a different group is skipped here.
        if group_of(mics, &m.id) != MicGroup::Preferred {
            continue; // a duplicate id whose first entry is not Preferred
        }
        if let Some(d) = connected.iter().find(|d| d.id == m.id) {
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
/// devices as `Neutral`, in `connected` order. Never reorders or removes entries.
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
