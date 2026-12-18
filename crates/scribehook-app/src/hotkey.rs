//! The global shortcut: parsing the settings text and keeping one binding registered.

use global_hotkey::GlobalHotKeyManager;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};

/// Why a shortcut cannot be used (shown with the problems list, translated by i18n).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyIssue {
    /// Not a valid shortcut: unknown key, or a key without a modifier (only F13–F24 may
    /// stand alone).
    Unparsable,
    /// Another program (or Windows) already uses it.
    InUse,
}

/// Parses `Ctrl+Alt+R`-style text: modifiers (`Ctrl`, `Alt`, `Shift`, `Win`) and one key
/// (`A`–`Z`, `0`–`9`, `F1`–`F24`), case and spaces ignored.
///
/// # Errors
/// [`HotkeyIssue::Unparsable`].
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
    if mods.is_empty() && !is_standalone(key) {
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
}

impl HotkeyBinding {
    /// A binding with nothing registered yet.
    ///
    /// # Errors
    /// The OS hotkey machinery is unavailable.
    pub fn new() -> Result<Self, global_hotkey::Error> {
        Ok(Self {
            manager: GlobalHotKeyManager::new()?,
            current: None,
        })
    }

    /// The registered shortcut, if any.
    pub fn current(&self) -> Option<HotKey> {
        self.current
    }

    /// Registers the shortcut `s` in place of the current one. On failure the current one
    /// stays registered (it is put back if it had to be released first).
    ///
    /// # Errors
    /// [`HotkeyIssue::Unparsable`] or [`HotkeyIssue::InUse`].
    pub fn rebind(&mut self, s: &str) -> Result<(), HotkeyIssue> {
        let new = parse(s)?;
        if self.current.is_some_and(|old| old.id() == new.id()) {
            return Ok(());
        }
        let old = self.current.take();
        if let Some(old) = old
            && let Err(e) = self.manager.unregister(old)
        {
            tracing::warn!(error = ?e, "old shortcut not released");
        }
        match self.manager.register(new) {
            Ok(()) => {
                self.current = Some(new);
                Ok(())
            }
            Err(e) => {
                tracing::warn!(error = ?e, "shortcut not registered");
                if let Some(old) = old {
                    match self.manager.register(old) {
                        Ok(()) => self.current = Some(old),
                        Err(e) => tracing::warn!(error = ?e, "old shortcut not restored"),
                    }
                }
                Err(HotkeyIssue::InUse)
            }
        }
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
    fn parse_rejects_bare_letter_and_garbage() {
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
            "Ctrl+Ä",
        ] {
            assert_eq!(parse(s), Err(HotkeyIssue::Unparsable), "{s:?}");
        }
    }

    #[test]
    fn parse_is_case_and_space_insensitive() {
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
