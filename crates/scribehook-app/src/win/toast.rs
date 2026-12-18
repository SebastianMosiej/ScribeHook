//! Windows toast notifications (WinRT), and the tray balloon used when toasts fail.
//!
//! An unpackaged app shows toasts under an AppUserModelID registered per user in
//! `HKCU\Software\Classes\AppUserModelId\<APP_ID>`.

use std::path::Path;

use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegSetValueExW,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::Shell::{
    NIF_INFO, NIIF_INFO, NIIF_RESPECT_QUIET_TIME, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::core::{HSTRING, w};

/// The AppUserModelID toasts are shown under (and the name Windows lists them with).
pub const APP_ID: &str = "ScribeHook";
/// The registry key of [`APP_ID`], under `HKEY_CURRENT_USER` (must end in `APP_ID`).
const APP_ID_KEY: windows::core::PCWSTR = w!("Software\\Classes\\AppUserModelId\\ScribeHook");
/// The highest tray icon id probed for (tray-icon numbers its icons from 1 per process).
const MAX_TRAY_ID: u32 = 32;

/// Registers [`APP_ID`] for the current user (its display name). Idempotent.
///
/// # Errors
/// The registry refused the key or the value.
pub fn register_app_id() -> windows::core::Result<()> {
    let mut key = HKEY::default();
    // SAFETY: valid key path and out-pointer; the key is closed below.
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            APP_ID_KEY,
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()?;
    }
    let name: Vec<u8> = APP_ID
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    // SAFETY: `key` is open; `name` is a NUL-terminated UTF-16 string.
    let set = unsafe { RegSetValueExW(key, w!("DisplayName"), None, REG_SZ, Some(&name)) };
    // SAFETY: `key` was opened above and is not used again.
    let _ = unsafe { RegCloseKey(key) };
    set.ok()
}

/// Makes WinRT usable on this thread (before the first toast).
pub fn init_winrt() {
    // SAFETY: no pointers. S_FALSE (already initialised) and RPC_E_CHANGED_MODE (the
    // thread keeps its single-threaded apartment, where toasts work too) are both fine,
    // so the result is ignored.
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
}

/// Shows a notice as a toast when `try_toast`, otherwise (or when the toast fails) as a
/// balloon on `balloon`. Returns the toast's error when one was tried and failed.
pub fn show_notice(
    title: &str,
    body: &str,
    button: Option<(&str, &str)>,
    try_toast: bool,
    balloon: Option<BalloonTarget>,
) -> Option<windows::core::Error> {
    let failed = if try_toast {
        match show_toast(title, body, button) {
            Ok(()) => return None,
            Err(e) => Some(e),
        }
    } else {
        None
    };
    if !balloon.is_some_and(|b| b.show(title, body)) {
        tracing::warn!("notification not shown");
    }
    failed
}

/// Shows a toast with `title`, `body` and, if given, a button `(label, uri)` that opens
/// the URI (a `file:` URI opens a folder, also after the app has closed).
///
/// # Errors
/// WinRT is unavailable, the XML was refused, or the app id is not registered.
pub fn show_toast(
    title: &str,
    body: &str,
    button: Option<(&str, &str)>,
) -> windows::core::Result<()> {
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(toast_xml(title, body, button)))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?.Show(&toast)
}

/// The toast's XML; every text is escaped.
pub fn toast_xml(title: &str, body: &str, button: Option<(&str, &str)>) -> String {
    let actions = button.map_or_else(String::new, |(label, uri)| {
        format!(
            "<actions><action content=\"{}\" activationType=\"protocol\" arguments=\"{}\"/></actions>",
            escape(label),
            escape(uri)
        )
    });
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual>{actions}</toast>",
        escape(title),
        escape(body)
    )
}

/// `text` safe inside XML content and attribute values.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// A `file:` URI for `dir` (`C:\a b` → `file:///C:/a%20b/`, `\\srv\share` →
/// `file://srv/share/`), percent-encoding everything but unreserved characters, `/` and
/// `:`.
pub fn file_uri(dir: &Path) -> String {
    let text = dir.to_string_lossy().replace('\\', "/");
    // `\\?\C:\x` is `C:\x`, `\\?\UNC\srv\share` is `\\srv\share`.
    let text = match text.strip_prefix("//?/") {
        Some(rest) => match rest.strip_prefix("UNC/") {
            Some(unc) => format!("//{unc}"),
            None => rest.to_owned(),
        },
        None => text,
    };
    let (mut out, path) = match text.strip_prefix("//") {
        // A network share: the server is the URI's host.
        Some(unc) => (String::from("file://"), unc.to_owned()),
        None => (String::from("file:///"), text),
    };
    for b in path.trim_end_matches('/').bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out.push('/');
    out
}

/// Where tray balloons go: the tray icon's window and its id there. Plain numbers, so it
/// can be handed to the notifier thread (`Shell_NotifyIconW` works from any thread).
#[derive(Debug, Clone, Copy)]
pub struct BalloonTarget {
    hwnd: isize,
    id: u32,
}

impl BalloonTarget {
    /// Finds the icon on `hwnd`, the window tray-icon made for it (one icon per window):
    /// the id that the shell accepts a change for. tray-icon does not expose the id.
    pub fn find(hwnd: isize) -> Option<BalloonTarget> {
        (1..=MAX_TRAY_ID)
            .map(|id| BalloonTarget { hwnd, id })
            // An empty change: accepted only for an icon that exists.
            .find(|t| t.modify(&mut t.data()))
    }

    /// Shows a balloon on the tray icon (Windows shows it as a notification).
    pub fn show(self, title: &str, body: &str) -> bool {
        let mut data = self.data();
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME;
        copy_truncated(&mut data.szInfoTitle, title);
        copy_truncated(&mut data.szInfo, body);
        self.modify(&mut data)
    }

    fn data(self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: u32::try_from(size_of::<NOTIFYICONDATAW>()).unwrap_or(u32::MAX),
            hWnd: HWND(self.hwnd as *mut _),
            uID: self.id,
            ..Default::default()
        }
    }

    fn modify(self, data: &mut NOTIFYICONDATAW) -> bool {
        // SAFETY: `data` is a fully initialised NOTIFYICONDATAW with its size set.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, data) }.as_bool()
    }
}

/// Copies `text` into a fixed UTF-16 field, cut to fit with its NUL (never between the
/// two halves of a character).
fn copy_truncated(field: &mut [u16], text: &str) {
    let room = field.len() - 1;
    let mut n = 0;
    for (slot, unit) in field.iter_mut().zip(text.encode_utf16().take(room)) {
        *slot = unit;
        n += 1;
    }
    if n > 0 && (0xD800..=0xDBFF).contains(&field[n - 1]) {
        n -= 1;
    }
    field[n] = 0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn toast_text_is_escaped() {
        let xml = toast_xml("A & B", "<x> \"y\"", Some(("Open", "file:///C:/a&b/")));
        assert!(xml.contains("<text>A &amp; B</text>"), "{xml}");
        assert!(
            xml.contains("<text>&lt;x&gt; &quot;y&quot;</text>"),
            "{xml}"
        );
        assert!(xml.contains("arguments=\"file:///C:/a&amp;b/\""), "{xml}");
        assert!(!toast_xml("t", "b", None).contains("<actions>"));
    }

    #[test]
    fn folder_uri_is_percent_encoded() {
        let dir = PathBuf::from(r"C:\Notes archive\zażółć");
        assert_eq!(
            file_uri(&dir),
            "file:///C:/Notes%20archive/za%C5%BC%C3%B3%C5%82%C4%87/"
        );
        assert_eq!(file_uri(&PathBuf::from(r"D:\")), "file:///D:/");
        assert_eq!(
            file_uri(&PathBuf::from(r"\\srv\share\a b")),
            "file://srv/share/a%20b/"
        );
        assert_eq!(
            file_uri(&PathBuf::from(r"\\?\UNC\srv\share")),
            "file://srv/share/"
        );
        assert_eq!(file_uri(&PathBuf::from(r"\\?\C:\x")), "file:///C:/x/");
    }

    #[test]
    fn app_id_key_names_the_app_id() {
        // SAFETY: a static NUL-terminated literal.
        let key = unsafe { APP_ID_KEY.to_string() }.unwrap();
        assert!(key.ends_with(&format!("\\{APP_ID}")), "{key}");
    }

    /// Shows a real toast (manual check: a "ScribeHook test" notification appears).
    #[test]
    #[ignore = "shows a notification on the desktop"]
    fn a_toast_is_accepted_by_windows() {
        register_app_id().expect("app id registered");
        show_toast(
            "ScribeHook test",
            "A test notification.",
            Some(("Open", "file:///C:/")),
        )
        .expect("toast shown");
    }

    #[test]
    fn balloon_text_is_cut_to_its_field() {
        let mut field = [7u16; 4];
        copy_truncated(&mut field, "abcdef");
        assert_eq!(field, [97, 98, 99, 0]);
        copy_truncated(&mut field, "x");
        assert_eq!(field[..2], [120, 0]);
        // "ab" then a character of two units: only its first half would fit.
        copy_truncated(&mut field, "ab\u{1F600}");
        assert_eq!(field[..3], [97, 98, 0]);
    }
}
