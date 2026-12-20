//! The microphone list's rules, without UI: row order and the edits the tab offers.
//! Identity is the endpoint id only; names are for display.

use std::collections::HashSet;

use scribehook_core::audio::DeviceInfo;
use scribehook_core::audio::merge_known;
use scribehook_core::settings::{MicEntry, MicGroup};

use crate::ui::draft::Draft;

/// One row of the Microphones tab.
#[derive(Debug, Clone, PartialEq)]
pub struct MicRow {
    /// Stable endpoint id.
    pub id: String,
    /// The connected device's name, else the last known one; empty when neither is
    /// known (the tab shows "Unnamed device").
    pub name: String,
    /// Its group.
    pub group: MicGroup,
    /// Plugged in now.
    pub connected: bool,
    /// Live input level in dBFS, filled in by the tab while levels are measured.
    pub level_dbfs: Option<f32>,
}

/// The rows: known and newly connected devices ([`merge_known`]), Preferred first in their
/// priority order, then Neutral, then Blocked (each in list order). Disconnected devices
/// stay listed with their last name.
pub fn rows(mics: &[MicEntry], connected: &[DeviceInfo]) -> Vec<MicRow> {
    let mut merged = mics.to_vec();
    merge_known(&mut merged, connected);
    // A repeated id counts once, by its first entry, as in selection (`select_device`).
    let mut seen = HashSet::new();
    let unique: Vec<&MicEntry> = merged.iter().filter(|m| seen.insert(&m.id)).collect();
    [MicGroup::Preferred, MicGroup::Neutral, MicGroup::Blocked]
        .into_iter()
        .flat_map(|g| unique.iter().filter(move |m| m.group == g))
        .map(|m| {
            let device = connected.iter().find(|d| d.id == m.id);
            let name = device
                .map(|d| d.name.as_str())
                .filter(|n| !n.is_empty())
                .unwrap_or(&m.last_name);
            MicRow {
                id: m.id.clone(),
                name: name.to_string(),
                group: m.group,
                connected: device.is_some(),
                level_dbfs: None,
            }
        })
        .collect()
}

/// Drops repeated ids, keeping each first entry: the one that already decides the group
/// (as in `select_device`), so nothing changes except that a later copy can no longer
/// take its place when entries move.
fn drop_repeats(mics: &mut Vec<MicEntry>) {
    let mut seen = HashSet::new();
    mics.retain(|m| seen.insert(m.id.clone()));
}

/// Indices of the Preferred entries, in priority order.
fn preferred_positions(mics: &[MicEntry]) -> Vec<usize> {
    (0..mics.len())
        .filter(|&i| mics[i].group == MicGroup::Preferred)
        .collect()
}

/// Swaps `id` with its Preferred neighbour, `step` places away in the priority order.
fn shift(mics: &mut Vec<MicEntry>, id: &str, step: isize) {
    drop_repeats(mics);
    let pos = preferred_positions(mics);
    let Some(k) = pos.iter().position(|&i| mics[i].id == id) else {
        return;
    };
    if let Some(&other) = k.checked_add_signed(step).and_then(|j| pos.get(j)) {
        mics.swap(pos[k], other);
    }
}

/// Moves a Preferred entry one place up in the priority order (past the previous
/// Preferred entry); other entries do not move.
pub fn move_up(mics: &mut Vec<MicEntry>, id: &str) {
    shift(mics, id, -1);
}

/// Moves a Preferred entry one place down in the priority order.
pub fn move_down(mics: &mut Vec<MicEntry>, id: &str) {
    shift(mics, id, 1);
}

/// The user confirmed that `d` is their microphone (the missing-microphone window's
/// offer): it is listed (a device new to the app is not yet, as a seen device it goes
/// into the saved settings too) and made Preferred in the edited settings only, so the
/// Microphones tab shows the change until Save.
pub fn make_preferred(draft: &mut Draft, d: &DeviceInfo) {
    let seen = std::slice::from_ref(d);
    if !draft.base().microphones.iter().any(|m| m.id == d.id) {
        draft.rebase(|s| merge_known(&mut s.microphones, seen));
    }
    set_group(&mut draft.settings.microphones, &d.id, MicGroup::Preferred);
}

/// Puts `id` into group `g`. Becoming Preferred puts it last in the priority order.
pub fn set_group(mics: &mut Vec<MicEntry>, id: &str, g: MicGroup) {
    drop_repeats(mics);
    let Some(i) = mics.iter().position(|m| m.id == id) else {
        return;
    };
    if g == MicGroup::Preferred && mics[i].group != MicGroup::Preferred {
        let mut entry = mics.remove(i);
        entry.group = g;
        let at = preferred_positions(mics)
            .last()
            .map_or(mics.len(), |&p| p + 1);
        mics.insert(at, entry);
    } else {
        mics[i].group = g;
    }
}

/// How a microphone is named on screen. Windows names an input "<what it is> (<device>)",
/// e.g. "Microphone (USB Audio Device)"; `short` keeps only the device part (from the
/// first " (" to the last ")", so brackets inside it stay). The number Windows adds to
/// tell identical devices apart ("2- USB Audio Device") is kept. A name without that
/// shape is shown whole.
pub fn display_name(name: &str, short: bool) -> &str {
    if !short {
        return name;
    }
    let device = name
        .split_once(" (")
        .and_then(|(_, rest)| rest.rfind(')').map(|end| rest[..end].trim()));
    match device {
        Some(d) if !d.is_empty() => d,
        _ => name,
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_new_to_the_app_is_listed_and_made_preferred_unsaved() {
        let saved = scribehook_core::settings::Settings {
            microphones: vec![MicEntry {
                id: "a".into(),
                last_name: "Headset".into(),
                group: MicGroup::Preferred,
            }],
            ..Default::default()
        };
        let mut draft = Draft::new(saved);
        let back = DeviceInfo {
            id: "a2".into(),
            name: "Headset".into(),
        };
        make_preferred(&mut draft, &back);
        let group = |mics: &[MicEntry]| mics.iter().find(|m| m.id == "a2").map(|m| m.group);
        assert_eq!(group(&draft.base().microphones), Some(MicGroup::Neutral));
        assert_eq!(
            group(&draft.settings.microphones),
            Some(MicGroup::Preferred)
        );
        assert!(draft.is_dirty(), "the change waits for Save");
    }

    #[test]
    fn short_names_keep_the_device_part() {
        let short = |n| display_name(n, true);
        assert_eq!(short("Microphone (USB Audio Device)"), "USB Audio Device");
        assert_eq!(short("Line In (Brand(R) Audio)"), "Brand(R) Audio");
        assert_eq!(
            short("Microphone (2- USB Audio Device)"),
            "2- USB Audio Device"
        );
        assert_eq!(short("Headset Microphone (Model X )"), "Model X");
        assert_eq!(short("Plain name"), "Plain name");
        assert_eq!(short("Empty ()"), "Empty ()");
        assert_eq!(short("Unclosed (part"), "Unclosed (part");
        assert_eq!(short(""), "");
        assert_eq!(
            display_name("Microphone (USB Audio Device)", false),
            "Microphone (USB Audio Device)"
        );
    }
    fn entry(id: &str, group: MicGroup) -> MicEntry {
        MicEntry {
            id: id.into(),
            last_name: format!("{id} (last)"),
            group,
        }
    }

    fn device(id: &str, name: &str) -> DeviceInfo {
        DeviceInfo {
            id: id.into(),
            name: name.into(),
        }
    }

    fn ids(mics: &[MicEntry]) -> Vec<&str> {
        mics.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn rows_list_preferred_then_neutral_then_blocked_and_keep_unplugged() {
        let mics = [
            entry("blocked", MicGroup::Blocked),
            entry("neutral", MicGroup::Neutral),
            entry("pref-2", MicGroup::Preferred),
            entry("pref-1", MicGroup::Preferred),
        ];
        let connected = [
            device("pref-1", "Headset"),
            device("new", "Webcam"),
            device("blocked", ""),
        ];
        let r = rows(&mics, &connected);
        let order: Vec<&str> = r.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(order, ["pref-2", "pref-1", "neutral", "new", "blocked"]);
        let by = |id: &str| r.iter().find(|m| m.id == id).unwrap().clone();
        assert!(!by("pref-2").connected);
        assert_eq!(
            by("pref-2").name,
            "pref-2 (last)",
            "disconnected: last name"
        );
        assert!(by("pref-1").connected);
        assert_eq!(by("pref-1").name, "Headset");
        assert_eq!(
            by("new").group,
            MicGroup::Neutral,
            "unseen devices are neutral"
        );
        assert_eq!(
            by("blocked").name,
            "blocked (last)",
            "an empty name keeps the last one"
        );
        assert!(r.iter().all(|m| m.level_dbfs.is_none()));
    }

    #[test]
    fn move_up_down_only_within_preferred() {
        let mut mics = vec![
            entry("a", MicGroup::Preferred),
            entry("n", MicGroup::Neutral),
            entry("b", MicGroup::Preferred),
        ];
        move_up(&mut mics, "b");
        assert_eq!(ids(&mics), ["b", "n", "a"], "past the neutral entry");
        move_up(&mut mics, "b");
        assert_eq!(ids(&mics), ["b", "n", "a"], "already first");
        move_down(&mut mics, "b");
        assert_eq!(ids(&mics), ["a", "n", "b"]);
        move_down(&mut mics, "b");
        assert_eq!(ids(&mics), ["a", "n", "b"], "already last");
        move_up(&mut mics, "n");
        assert_eq!(ids(&mics), ["a", "n", "b"], "neutral entries have no order");
    }

    #[test]
    fn repeated_ids_count_once_in_rows_and_moves() {
        let mut mics = vec![
            entry("a", MicGroup::Preferred),
            entry("a", MicGroup::Blocked),
            entry("b", MicGroup::Preferred),
        ];
        let r = rows(&mics, &[]);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].group, MicGroup::Preferred, "the first entry decides");
        move_down(&mut mics, "a");
        assert_eq!(
            ids(&mics),
            ["b", "a"],
            "moved past b; the later copy is gone"
        );
        assert_eq!(mics[1].group, MicGroup::Preferred, "still preferred");
    }

    #[test]
    fn set_group_preferred_appends_last() {
        let mut mics = vec![
            entry("n", MicGroup::Neutral),
            entry("a", MicGroup::Preferred),
            entry("b", MicGroup::Preferred),
            entry("x", MicGroup::Blocked),
        ];
        set_group(&mut mics, "n", MicGroup::Preferred);
        let preferred: Vec<&str> = mics
            .iter()
            .filter(|m| m.group == MicGroup::Preferred)
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(preferred, ["a", "b", "n"]);
        // Already preferred: keeps its place.
        set_group(&mut mics, "a", MicGroup::Preferred);
        assert_eq!(
            mics.iter()
                .find(|m| m.group == MicGroup::Preferred)
                .unwrap()
                .id,
            "a"
        );
        assert_eq!(mics.len(), 4);
    }

    #[test]
    fn unblocking_makes_neutral_and_unknown_ids_change_nothing() {
        let mut mics = vec![entry("x", MicGroup::Blocked)];
        set_group(&mut mics, "x", MicGroup::Neutral);
        assert_eq!(mics[0].group, MicGroup::Neutral);
        set_group(&mut mics, "missing", MicGroup::Blocked);
        assert_eq!(mics.len(), 1, "an unknown id changes nothing");
    }
}
