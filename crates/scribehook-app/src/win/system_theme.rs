//! Windows' app mode, light or dark (§10.1): `AppsUseLightTheme` under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`.

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::core::{PCWSTR, w};

const PERSONALIZE_KEY: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
const VALUE_NAME: PCWSTR = w!("AppsUseLightTheme");

/// Windows asks apps for dark mode. Read each time (cheap: one registry value).
pub fn system_prefers_dark() -> bool {
    let mut value = 0u32;
    let mut size = u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4);
    // SAFETY: `value` is a local DWORD and `size` its size in bytes; the names are static
    // NUL-terminated strings.
    let e = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PERSONALIZE_KEY,
            VALUE_NAME,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    dark_from((e == ERROR_SUCCESS).then_some(value))
}

/// Dark mode from the registry value: 0 asks for dark; a missing or unreadable value
/// counts as dark (the app's look before themes).
fn dark_from(apps_use_light_theme: Option<u32>) -> bool {
    apps_use_light_theme.is_none_or(|v| v == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_or_missing_means_dark() {
        assert!(dark_from(Some(0)));
        assert!(!dark_from(Some(1)));
        assert!(dark_from(None));
    }

    #[test]
    fn reading_the_registry_does_not_panic() {
        // Either answer is fine; reading must not fail or panic.
        let _ = system_prefers_dark();
    }
}
