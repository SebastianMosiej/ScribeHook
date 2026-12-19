//! The panic hook (§6.8): logs where the panic happened and tells the user, then runs
//! the default hook. Jobs on disk survive any panic by design.
//!
//! The panic's message is never logged: an `unwrap` or `expect` can quote a value (a
//! path, a response, note text), and the location already names the code.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crate::i18n::Lang;
use crate::notify::{self, Notice};
use crate::win::toast::{self, BalloonTarget};

const LANG_EN: u8 = 0;
const LANG_PL: u8 = 1;

/// Set once the app runs: where the notice goes when toasts fail. Unset (tests, the
/// time before the window system), a panic is only logged.
static TARGET: OnceLock<Option<BalloonTarget>> = OnceLock::new();
/// The language of the notice (`Lang` as a number, kept current by the app).
static LANG: AtomicU8 = AtomicU8::new(LANG_EN);
/// The user is told once per run, however many threads panic.
static TOLD: AtomicBool = AtomicBool::new(false);

/// Installs the hook; call once, before the other threads start.
pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", short_file(l.file()), l.line(), l.column()));
        tracing::error!(
            thread = thread.name().unwrap_or("unnamed"),
            location = location.as_deref().unwrap_or("unknown"),
            "panic"
        );
        tell_user();
        default(info);
    }));
}

/// The source file of a panic without the folders above its crate: a dependency's file is
/// an absolute path into the build machine's cargo registry, which names that account's
/// home folder. Relative paths (this workspace, the standard library) are kept.
fn short_file(file: &str) -> String {
    let absolute = file.starts_with(['/', '\\']) || file.as_bytes().get(1) == Some(&b':');
    if !absolute || file.starts_with("/rustc/") {
        return file.to_string();
    }
    let parts: Vec<&str> = file.split(['/', '\\']).collect();
    // From the crate folder: the one above the last `src`.
    match parts.iter().rposition(|p| *p == "src") {
        Some(i) if i > 0 => parts[i - 1..].join("/"),
        _ => parts.last().copied().unwrap_or_default().to_string(),
    }
}

/// Lets the hook show a notice from now on; `balloon` is the fallback for toasts.
pub fn arm(balloon: Option<BalloonTarget>, lang: Lang) {
    // Now, not only on the notifier thread: a panic may come before it gets to it.
    if let Err(e) = toast::register_app_id() {
        tracing::warn!(code = e.code().0, "toast app id not registered");
    }
    set_lang(lang);
    let _ = TARGET.set(balloon);
}

/// The language of the notice (after a settings change).
pub fn set_lang(lang: Lang) {
    let n = match lang {
        Lang::En => LANG_EN,
        Lang::Pl => LANG_PL,
    };
    LANG.store(n, Ordering::Relaxed);
}

/// Shows [`Notice::Panic`] on the panicking thread: the process may end before another
/// thread would get to it.
fn tell_user() {
    let Some(balloon) = TARGET.get() else {
        return;
    };
    if TOLD.swap(true, Ordering::Relaxed) {
        return;
    }
    let lang = match LANG.load(Ordering::Relaxed) {
        LANG_PL => Lang::Pl,
        _ => Lang::En,
    };
    let (title, body) = notify::render(lang, &Notice::Panic);
    toast::init_winrt();
    let _ = toast::show_notice(&title, &body, None, true, *balloon);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_locations_name_no_build_machine_folders() {
        let registry = r"C:\Users\builder\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\rubato-0.16.2\src\sinc.rs";
        assert_eq!(short_file(registry), "rubato-0.16.2/src/sinc.rs");
        let unix = "/home/builder/.cargo/registry/src/index/egui-0.38.1/src/ui.rs";
        assert_eq!(short_file(unix), "egui-0.38.1/src/ui.rs");
        // Already relative, or without the builder's folders: kept.
        let own = r"crates\scribehook-app\src\app.rs";
        assert_eq!(short_file(own), own);
        let std = "/rustc/abc123/library/core/src/option.rs";
        assert_eq!(short_file(std), std);
        // An absolute path without `src` keeps only its file name.
        assert_eq!(short_file(r"D:\build\gen\out.rs"), "out.rs");
    }
}
