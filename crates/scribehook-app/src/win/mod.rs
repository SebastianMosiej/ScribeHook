//! The Win32 window layer: the app's code that shows, hides, moves or restyles windows.
//!
//! "egui draws, Win32 decides visibility" (UI spike): eframe's `ViewportCommand::Visible`
//! is never used. Windows are shown without activation, the widget never takes focus, and
//! the settings window is brought to the front explicitly.

pub mod main_pump;
pub mod placement;
pub mod system_theme;
pub mod toast;
pub mod widget;

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAK, DWMWA_CLOAKED, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, MB_ICONERROR, MB_OK, MessageBoxW, SW_HIDE, SW_RESTORE, SW_SHOW,
    SW_SHOWNOACTIVATE, SetForegroundWindow, SetWindowTextW, ShowWindow,
};
use windows::core::{BOOL, HSTRING};

/// Shows `text` in a modal error box titled "ScribeHook" and waits for OK: for what the
/// user must hear when no window or notice can say it (the app ends at the start).
pub fn error_box(text: &str) {
    // SAFETY: both strings live across the call; no owner window is passed.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from("ScribeHook"),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// A window handle that can cross threads. Win32 window calls such as `ShowWindow` may be
/// made from any thread; across threads the call waits for the owning thread, so it
/// blocks while that thread is stuck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Hwnd(
    /// The raw handle value.
    pub isize,
);

impl Hwnd {
    /// Wraps a raw handle.
    pub fn from_raw(h: HWND) -> Self {
        Self(h.0 as isize)
    }

    /// The raw handle.
    pub fn raw(self) -> HWND {
        HWND(self.0 as *mut core::ffi::c_void)
    }
}

/// Shows the window without activating it (focus stays where the user is typing).
pub fn show_no_activate(h: Hwnd) {
    // SAFETY: ShowWindow accepts any handle; a stale one fails harmlessly.
    unsafe {
        let _ = ShowWindow(h.raw(), SW_SHOWNOACTIVATE);
    }
}

/// Opens `dir` in Explorer. Fire and forget: the shell shows its own error to the user and
/// reports failure only through the return code, which is logged (never the path).
pub fn open_folder(dir: &std::path::Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{PCWSTR, w};
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: both strings are NUL-terminated and outlive the call.
    let r = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(path.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW reports success with a value above 32.
    let code = r.0 as isize;
    if code <= 32 {
        tracing::warn!(code, "folder not opened");
    }
}

/// Asks for a folder with the shell's folder picker, modal to `owner`, opening at `start`
/// (if it exists). `None` when the user cancels or the picker cannot be shown (logged).
/// Call it on the UI thread: the picker runs its own message loop until it closes.
pub fn pick_folder(owner: Option<Hwnd>, start: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows::Win32::Foundation::ERROR_CANCELLED;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem,
        SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::core::PCWSTR;

    let pick = || -> windows::core::Result<Option<std::path::PathBuf>> {
        // SAFETY: COM calls on an initialised thread; every pointer passed outlives its
        // call, and the returned display name is freed exactly once.
        unsafe {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            let wide: Vec<u16> = start.as_os_str().encode_wide().chain([0]).collect();
            // A start folder that does not exist simply leaves the picker's own default.
            if let Ok(item) =
                SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide.as_ptr()), None)
            {
                let _ = dialog.SetFolder(&item);
            }
            if let Err(e) = dialog.Show(owner.map(Hwnd::raw)) {
                if e.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(None);
                }
                return Err(e);
            }
            let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = std::ffi::OsString::from_wide(name.as_wide());
            CoTaskMemFree(Some(name.0 as *const core::ffi::c_void));
            Ok(Some(path.into()))
        }
    };
    // SAFETY: balanced below; on a thread already initialised (eframe's) it only counts.
    let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let picked = pick();
    if init.is_ok() {
        // SAFETY: pairs the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    picked
        .inspect_err(|e| tracing::warn!(code = e.code().0, "folder picker unavailable"))
        .ok()
        .flatten()
}

/// Hides the window (no activation change).
pub fn hide(h: Hwnd) {
    // SAFETY: as in `show_no_activate`.
    unsafe {
        let _ = ShowWindow(h.raw(), SW_HIDE);
    }
}

/// Cloaks the window (`on`) or uncloaks it. A cloaked window keeps its state, `WS_VISIBLE`
/// included, but is never drawn: the root is cloaked while eframe shows it after its first
/// frame, so a start in the tray shows nothing.
pub fn cloak(h: Hwnd, on: bool) {
    let value = windows::core::BOOL::from(on);
    // SAFETY: the attribute is a BOOL read from a local of that size; a stale handle makes
    // the call fail harmlessly.
    let set = unsafe {
        DwmSetWindowAttribute(
            h.raw(),
            DWMWA_CLOAK,
            (&raw const value).cast(),
            size_of::<windows::core::BOOL>() as u32,
        )
    };
    if let Err(e) = set {
        tracing::warn!(code = e.code().0, "window cloak not changed");
    }
}

/// Whether the window is cloaked (by this app or by Windows).
pub fn is_cloaked(h: Hwnd) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the attribute is a u32 written into a local of that size; a stale handle
    // makes the call fail, read as not cloaked.
    let read = unsafe {
        DwmGetWindowAttribute(
            h.raw(),
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    };
    read.is_ok() && cloaked != 0
}

/// Whether the window has `WS_VISIBLE` (not whether it is on screen).
pub fn is_visible(h: Hwnd) -> bool {
    // SAFETY: as in `show_no_activate`.
    unsafe { IsWindowVisible(h.raw()).as_bool() }
}

/// Whether the window is visible and not minimised: what the user can actually see of it.
pub fn is_shown(h: Hwnd) -> bool {
    // SAFETY: as in `show_no_activate`.
    is_visible(h) && !unsafe { IsIconic(h.raw()).as_bool() }
}

/// Shows the window, restores it if minimised and makes it the foreground window (the
/// settings window, opened from the tray or a dialog). When Windows refuses the
/// foreground change (another app holds the foreground lock), this thread's input is
/// attached to the foreground thread for the call, which Windows accepts.
pub fn bring_to_front(h: Hwnd) {
    let hwnd = h.raw();
    // SAFETY: all calls take any handle and fail harmlessly on a stale one. The input
    // attachment is undone before returning, and only made between two different threads.
    unsafe {
        let cmd = if IsIconic(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        let _ = ShowWindow(hwnd, cmd);
        if SetForegroundWindow(hwnd).as_bool() {
            return;
        }
        let fg_thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let me = GetCurrentThreadId();
        if fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool() {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(me, fg_thread, false);
        }
    }
}

/// The Win32 handle of a window eframe gives a handle for (the root window).
pub fn from_window_handle(w: &impl raw_window_handle::HasWindowHandle) -> Option<Hwnd> {
    match w.window_handle().ok()?.as_raw() {
        raw_window_handle::RawWindowHandle::Win32(h) => Some(Hwnd(h.hwnd.get())),
        _ => None,
    }
}

/// Sets a window's caption.
pub fn set_title(h: Hwnd, title: &str) {
    // SAFETY: any handle is accepted and a stale one fails harmlessly.
    let _ = unsafe { SetWindowTextW(h.raw(), &HSTRING::from(title)) };
}

/// A top-level window of this process with exactly this title (eframe exposes no handle
/// of a deferred or immediate viewport, so the handle is found by title; the UI spike
/// did the same). Give `title` a fixed, untranslated name unique to the window, not its
/// caption: a translation could match another window, or change before the lookup.
pub fn find_own_window(title: &str) -> Option<Hwnd> {
    struct Find {
        pid: u32,
        title: Vec<u16>,
        found: Option<Hwnd>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        // SAFETY: lp is the `&mut Find` passed to the synchronous EnumWindows call below,
        // which outlives every callback.
        let f = unsafe { &mut *(lp.0 as *mut Find) };
        let mut pid = 0u32;
        // SAFETY: hwnd is valid for the duration of the callback; pid and buf are locals.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == f.pid {
            let mut buf = [0u16; 256];
            // SAFETY: as above.
            let n = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
            if buf[..n] == f.title[..] {
                f.found = Some(Hwnd::from_raw(hwnd));
                return false.into();
            }
        }
        true.into()
    }
    let mut f = Find {
        // SAFETY: no preconditions.
        pid: unsafe { GetCurrentProcessId() },
        title: title.encode_utf16().collect(),
        found: None,
    };
    // SAFETY: `f` outlives the synchronous EnumWindows call that passes it to `cb`.
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut f as *mut Find as isize));
    }
    f.found
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
    };
    use windows::core::w;

    #[test]
    fn a_cloaked_window_stays_cloaked_until_uncloaked() {
        // SAFETY: a hidden top-level window of a system class, destroyed below.
        let raw = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("cloak test"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                100,
                100,
                None,
                None,
                None,
                None,
            )
        }
        .expect("window created");
        let h = Hwnd::from_raw(raw);
        assert!(!is_cloaked(h));
        cloak(h, true);
        assert!(is_cloaked(h), "cloaked");
        show_no_activate(h);
        assert!(is_visible(h) && is_cloaked(h), "shown, still cloaked");
        cloak(h, false);
        assert!(!is_cloaked(h), "uncloaked");
        // SAFETY: the window was created above on this thread.
        let _ = unsafe { DestroyWindow(raw) };
    }

    #[test]
    fn a_window_found_by_its_fixed_name_keeps_its_handle_under_a_new_caption() {
        // SAFETY: a hidden top-level window of a system class, destroyed below.
        let raw = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("ScribeHook find test window"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                100,
                100,
                None,
                None,
                None,
                None,
            )
        }
        .expect("window created");
        let h = Hwnd::from_raw(raw);
        assert_eq!(find_own_window("ScribeHook find test window"), Some(h));
        set_title(h, "Brak mikrofonu");
        assert_eq!(find_own_window("ScribeHook find test window"), None);
        assert_eq!(find_own_window("Brak mikrofonu"), Some(h));
        // SAFETY: the window was created above on this thread.
        let _ = unsafe { DestroyWindow(raw) };
    }
}
