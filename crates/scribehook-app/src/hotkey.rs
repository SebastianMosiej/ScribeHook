//! The global shortcut: parsing the settings text and keeping one binding registered.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use global_hotkey::GlobalHotKeyManager;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};

/// Why a shortcut cannot be used (shown with the problems list, translated by i18n).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyIssue {
    /// Not a valid shortcut: an unknown or second key, a repeated modifier, or no Ctrl, Alt
    /// or Win (only F13–F24 may go without one).
    Unparsable,
    /// Windows refused to register it, usually because another program uses it.
    InUse,
    /// The system's shortcut service could not be started: no shortcut works.
    Unavailable,
}

/// Parses `Ctrl+Alt+R`-style text: modifiers first (`Ctrl`, `Alt`, `Shift`, `Win`), then
/// one key (`A`–`Z`, `0`–`9`, `F1`–`F24`); case and spaces are ignored. Shift alone is not
/// enough, because it would take a capital letter away from every program.
///
/// # Errors
/// [`HotkeyIssue::Unparsable`] for anything else.
pub fn parse(s: &str) -> Result<HotKey, HotkeyIssue> {
    let mut mods = Modifiers::empty();
    let mut key = None;
    for part in s.split('+') {
        let part = part.trim().to_ascii_uppercase();
        let m = match part.as_str() {
            "CTRL" | "CONTROL" => Modifiers::CONTROL,
            "ALT" => Modifiers::ALT,
            "SHIFT" => Modifiers::SHIFT,
            "WIN" | "SUPER" | "META" => Modifiers::META,
            _ => {
                if key.is_some() {
                    return Err(HotkeyIssue::Unparsable);
                }
                key = Some(key_code(&part).ok_or(HotkeyIssue::Unparsable)?);
                continue;
            }
        };
        if mods.contains(m) || key.is_some() {
            return Err(HotkeyIssue::Unparsable);
        }
        mods |= m;
    }
    let key = key.ok_or(HotkeyIssue::Unparsable)?;
    let real_modifier = Modifiers::CONTROL | Modifiers::ALT | Modifiers::META;
    if !mods.intersects(real_modifier) && !is_standalone(key) {
        return Err(HotkeyIssue::Unparsable);
    }
    Ok(HotKey::new(Some(mods), key))
}

/// The canonical text of `h` (`Ctrl+Alt+R`); [`parse`] reads it back.
pub fn format(h: &HotKey) -> String {
    let mut parts: Vec<String> = [
        (Modifiers::CONTROL, "Ctrl"),
        (Modifiers::ALT, "Alt"),
        (Modifiers::SHIFT, "Shift"),
        (Modifiers::META, "Win"),
    ]
    .into_iter()
    .filter(|(m, _)| h.mods.contains(*m))
    .map(|(_, name)| name.to_owned())
    .collect();
    parts.push(key_name(h.key));
    parts.join("+")
}

/// `A`–`Z`, `0`–`9`, `F1`–`F24` (upper case).
fn key_code(name: &str) -> Option<Code> {
    let code = match name.as_bytes() {
        [c @ b'A'..=b'Z'] => format!("Key{}", *c as char),
        [d @ b'0'..=b'9'] => format!("Digit{}", *d as char),
        [b'F', rest @ ..] => {
            let n: u8 = std::str::from_utf8(rest).ok()?.parse().ok()?;
            if !(1..=24).contains(&n) || rest.starts_with(b"0") {
                return None;
            }
            format!("F{n}")
        }
        _ => return None,
    };
    code.parse().ok()
}

fn key_name(key: Code) -> String {
    let s = key.to_string();
    s.strip_prefix("Key")
        .or_else(|| s.strip_prefix("Digit"))
        .unwrap_or(&s)
        .to_owned()
}

/// F13–F24 exist on no ordinary keyboard, so they may be used without a modifier.
fn is_standalone(key: Code) -> bool {
    key_name(key)
        .strip_prefix('F')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (13..=24).contains(&n))
}

/// The registered shortcut. Create and use it on the thread that runs the window message
/// loop (the UI thread): Windows delivers the hotkey there.
pub struct HotkeyBinding {
    manager: GlobalHotKeyManager,
    current: Option<HotKey>,
    /// The registered shortcut's id (0: none), for the press handler.
    current_id: Arc<AtomicU32>,
}

impl HotkeyBinding {
    /// A binding with nothing registered yet.
    ///
    /// # Errors
    /// [`HotkeyIssue::Unavailable`]: the system's shortcut service could not be started.
    pub fn new() -> Result<Self, HotkeyIssue> {
        let manager = GlobalHotKeyManager::new().map_err(|e| {
            tracing::error!(error = ?e, "shortcut service unavailable");
            HotkeyIssue::Unavailable
        })?;
        Ok(Self {
            manager,
            current: None,
            current_id: Arc::new(AtomicU32::new(0)),
        })
    }

    /// The registered shortcut, if any.
    pub fn current(&self) -> Option<HotKey> {
        self.current
    }

    /// The registered shortcut's id, kept up to date: the press handler compares event
    /// ids with it, so a shortcut released late can never start a recording.
    pub fn current_id(&self) -> Arc<AtomicU32> {
        self.current_id.clone()
    }

    /// Registers the shortcut `s` in place of the current one; `Ok` at once if it is the
    /// same. The new one is registered before the old one is released, so a failure
    /// leaves the old one working.
    ///
    /// # Errors
    /// [`HotkeyIssue::Unparsable`], or [`HotkeyIssue::InUse`] if Windows refuses it.
    pub fn rebind(&mut self, s: &str) -> Result<(), HotkeyIssue> {
        let new = parse(s)?;
        if self.current.is_some_and(|old| old.id() == new.id()) {
            return Ok(());
        }
        if let Err(e) = self.manager.register(new) {
            tracing::warn!(error = ?e, "shortcut not registered");
            return Err(HotkeyIssue::InUse);
        }
        if let Some(old) = self.current.replace(new)
            && let Err(e) = self.manager.unregister(old)
        {
            tracing::warn!(error = ?e, "old shortcut not released");
        }
        self.current_id.store(new.id(), Ordering::Relaxed);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_format_roundtrip() {
        for s in [
            "Ctrl+Alt+R",
            "Ctrl+Shift+F9",
            "F13",
            "Shift+Win+5",
            "Ctrl+Alt+Shift+F24",
        ] {
            let h = parse(s).unwrap();
            assert_eq!(format(&h), s);
            assert_eq!(parse(&format(&h)).unwrap(), h);
        }
    }

    #[test]
    fn parse_rejects_missing_modifier_and_malformed_text() {
        for s in [
            "R",
            "F9",
            "",
            "Ctrl+",
            "Ctrl+Alt",
            "Ctrl+Alt+R+T",
            "Ctrl+Hyper+R",
            "Ctrl+Ctrl+R",
            "+R",
            "Ctrl+F25",
            "Ctrl+F0",
            "Ctrl+F01",
            "Ctrl+Ä",
            "R+Ctrl",
            "Win+Super+R",
        ] {
            assert_eq!(parse(s), Err(HotkeyIssue::Unparsable), "{s:?}");
        }
    }

    #[test]
    fn shift_alone_is_not_enough() {
        // It would take the capital letter away from every program.
        for s in ["Shift+A", "Shift+5", "Shift+F9"] {
            assert_eq!(parse(s), Err(HotkeyIssue::Unparsable), "{s:?}");
        }
        assert!(parse("Shift+F13").is_ok());
        assert!(parse("Ctrl+Shift+A").is_ok());
    }

    #[test]
    fn win_key_aliases_are_one_modifier() {
        let win = parse("Win+R").unwrap();
        assert_eq!(parse("super+r").unwrap(), win);
        assert_eq!(parse("Meta+R").unwrap(), win);
    }

    #[test]
    fn parse_ignores_case_spaces_and_modifier_order() {
        assert_eq!(
            parse("ctrl + alt + r").unwrap(),
            parse("Ctrl+Alt+R").unwrap()
        );
        assert_eq!(
            parse(" CONTROL+ALT+R ").unwrap(),
            parse("Ctrl+Alt+R").unwrap()
        );
        assert_eq!(format(&parse("alt+ctrl+r").unwrap()), "Ctrl+Alt+R");
    }
}
