//! The panic hook (§6.8): logs where the panic happened and tells the user, then runs
//! the default hook. Jobs on disk survive any panic by design.
//!
//! The panic's message is never logged: an `unwrap` or `expect` can quote a value (a
//! path, a response, note text), and the location already names the code.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

use crate::i18n::Lang;
use crate::notify::{self, Notice};
use crate::win::toast::{self, BalloonTarget};

/// Set once the app runs: where the notice goes when toasts fail. Unset (tests, the
/// time before the window system), a panic is only logged.
static TARGET: OnceLock<Option<BalloonTarget>> = OnceLock::new();
/// The language of the notice (`Lang` as a number, kept current by the app).
static LANG: AtomicU8 = AtomicU8::new(LANG_EN);
/// The user is told once per run, however many threads panic.
static TOLD: AtomicBool = AtomicBool::new(false);

const LANG_EN: u8 = 0;
const LANG_PL: u8 = 1;

/// Installs the hook; call once, before the other threads start.
pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        tracing::error!(
            thread = thread.name().unwrap_or("unnamed"),
            location = location.as_deref().unwrap_or("unknown"),
            "panic"
        );
        tell_user();
        default(info);
    }));
}

/// Lets the hook show a notice from now on; `balloon` is the fallback for toasts.
pub fn arm(balloon: Option<BalloonTarget>, lang: Lang) {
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
    // SAFETY: an apartment this thread already has is kept (the call then fails).
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if toast::show_toast(&title, &body, None).is_err()
        && !balloon.is_some_and(|b| b.show(&title, &body))
    {
        tracing::warn!("panic notice not shown");
    }
}
