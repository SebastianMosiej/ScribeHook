//! The recording widget's window: never activated, never in the taskbar or Alt+Tab,
//! topmost, whole-window alpha, dragged by hand (UI spike sketches 1–2 and quirks 3, 4, 6).
//!
//! The process has one widget, so the subclass state is static.

use super::Hwnd;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, GWL_EXSTYLE, GWLP_WNDPROC, GetCursorPos, GetWindowLongPtrW, GetWindowRect,
    HWND_TOPMOST, LWA_ALPHA, MA_NOACTIVATE, STYLESTRUCT, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, WM_CAPTURECHANGED,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCDESTROY, WM_STYLECHANGING,
    WNDPROC, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

/// Ex-styles the widget must always have; winit rewrites `GWL_EXSTYLE` wholesale on every
/// window flag change (spike quirk 3), so the subclass forces them back.
pub const FORCE_EX: u32 = WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0 | WS_EX_LAYERED.0;

/// Fixed-point scale of the grab point (a fraction of the window size).
const GRAB_SCALE: f32 = 10_000.0;

/// The window procedure the subclass replaced (winit's, the same for every window of its
/// class); 0 while no subclass is installed.
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
/// Set by the UI each frame: the pointer is over the widget's background (not a button),
/// so a left press there starts a drag.
static DRAG_ALLOWED: AtomicBool = AtomicBool::new(false);
/// A drag is in progress (the window holds the mouse capture).
static DRAGGING: AtomicBool = AtomicBool::new(false);
/// A drag ended and nobody has taken the news yet.
static MOVE_ENDED: AtomicBool = AtomicBool::new(false);
/// Where the cursor grabbed the window, as a fraction of its width and height (scaled by
/// `GRAB_SCALE`). A fraction, not pixels: crossing to a monitor with another DPI resizes
/// the window, and the cursor must stay on the same spot of it.
static GRAB_FX: AtomicI32 = AtomicI32::new(0);
static GRAB_FY: AtomicI32 = AtomicI32::new(0);

/// Styles the widget window once its handle exists: forced ex-styles without
/// `WS_EX_APPWINDOW`, layered `alpha`, the subclass and topmost. Calling it again for the
/// same window only re-applies styles and alpha. Call it on the window's thread (the UI
/// thread), so no message reaches the subclass before it knows the original procedure.
pub fn prepare_widget(h: Hwnd, alpha: u8) {
    let hwnd = h.raw();
    let ours = subclass as *const () as isize;
    // SAFETY: hwnd is a window of this process and this is its thread, so the subclass
    // runs only after ORIG_WNDPROC holds the procedure it replaced. The current procedure
    // is checked first, so the subclass never replaces (and forwards to) itself, also when
    // Windows reuses a handle value for a new window.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            ((ex | FORCE_EX) & !WS_EX_APPWINDOW.0) as isize,
        );
        if GetWindowLongPtrW(hwnd, GWLP_WNDPROC) != ours {
            let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ours);
            if prev == 0 {
                tracing::warn!("widget subclass not installed");
            } else {
                ORIG_WNDPROC.store(prev, Ordering::SeqCst);
            }
        }
    }
    set_alpha(h, alpha);
    make_topmost(hwnd);
}

/// Sets the whole-window opacity (per-pixel alpha does not work with glow, quirk 6). Call
/// it again after a theme change.
pub fn set_alpha(h: Hwnd, alpha: u8) {
    // SAFETY: any handle; fails harmlessly on a stale one.
    unsafe {
        let _ = SetLayeredWindowAttributes(h.raw(), COLORREF(0), alpha, LWA_ALPHA);
    }
}

fn make_topmost(hwnd: HWND) {
    // SAFETY: any handle; fails harmlessly on a stale one.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// Shows the widget without activation and re-asserts topmost.
pub fn show(h: Hwnd) {
    super::show_no_activate(h);
    make_topmost(h.raw());
}

/// Hides the widget and forgets the drag permission, so a stale "allowed" from the last
/// frame cannot start a drag on the next show.
pub fn hide(h: Hwnd) {
    set_drag_allowed(false);
    super::hide(h);
}

/// Called by the UI every frame: whether a left press at the pointer starts a drag.
pub fn set_drag_allowed(allowed: bool) {
    DRAG_ALLOWED.store(allowed, Ordering::Relaxed);
}

/// True once after a drag has ended (then the placement is saved after a quiet period).
pub fn take_move_ended() -> bool {
    MOVE_ENDED.swap(false, Ordering::SeqCst)
}

fn cursor() -> Option<POINT> {
    let mut p = POINT::default();
    // SAFETY: `p` is a local out parameter.
    unsafe { GetCursorPos(&mut p) }.ok().map(|()| p)
}

fn window_rect(h: HWND) -> Option<RECT> {
    let mut rc = RECT::default();
    // SAFETY: `rc` is a local out parameter; any handle.
    unsafe { GetWindowRect(h, &mut rc) }.ok().map(|()| rc)
}

fn fraction(offset: i32, size: i32) -> i32 {
    if size <= 0 {
        return 0;
    }
    (offset as f32 / size as f32 * GRAB_SCALE) as i32
}

unsafe extern "system" fn subclass(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Clicks never activate the widget (quirk 4).
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_STYLECHANGING if wp.0 as i32 == GWL_EXSTYLE.0 => {
            // SAFETY: for WM_STYLECHANGING, lp points to a writable STYLESTRUCT.
            let ss = unsafe { &mut *(lp.0 as *mut STYLESTRUCT) };
            ss.styleNew = (ss.styleNew | FORCE_EX) & !WS_EX_APPWINDOW.0;
        }
        WM_LBUTTONDOWN if DRAG_ALLOWED.load(Ordering::Relaxed) => {
            if let (Some(p), Some(rc)) = (cursor(), window_rect(h)) {
                GRAB_FX.store(
                    fraction(p.x - rc.left, rc.right - rc.left),
                    Ordering::Relaxed,
                );
                GRAB_FY.store(
                    fraction(p.y - rc.top, rc.bottom - rc.top),
                    Ordering::Relaxed,
                );
                DRAGGING.store(true, Ordering::SeqCst);
                // SAFETY: h is this window, on its own thread.
                unsafe { SetCapture(h) };
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE if DRAGGING.load(Ordering::SeqCst) => {
            if let (Some(p), Some(rc)) = (cursor(), window_rect(h)) {
                let at = |frac: &AtomicI32, size: i32| {
                    (frac.load(Ordering::Relaxed) as f32 / GRAB_SCALE * size as f32) as i32
                };
                let x = p.x - at(&GRAB_FX, rc.right - rc.left);
                let y = p.y - at(&GRAB_FY, rc.bottom - rc.top);
                // SAFETY: h is this window.
                unsafe {
                    let _ = SetWindowPos(
                        h,
                        None,
                        x,
                        y,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
                    );
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP if DRAGGING.load(Ordering::SeqCst) => {
            // Ends the drag through WM_CAPTURECHANGED below.
            // SAFETY: no preconditions.
            unsafe {
                let _ = ReleaseCapture();
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED if DRAGGING.swap(false, Ordering::SeqCst) => {
            MOVE_ENDED.store(true, Ordering::SeqCst);
        }
        WM_NCDESTROY => DRAGGING.store(false, Ordering::SeqCst),
        _ => {}
    }
    // SAFETY: ORIG_WNDPROC holds the previous window procedure that SetWindowLongPtrW
    // returned when the subclass was installed (stored only when non-zero, before any
    // message reached the subclass): a function pointer stored as isize, and WNDPROC
    // (Option<fn>) has the same size and null niche.
    let orig: WNDPROC = unsafe { std::mem::transmute(ORIG_WNDPROC.load(Ordering::SeqCst)) };
    // SAFETY: forwards the message unchanged to the original procedure of the same window.
    unsafe { CallWindowProcW(orig, h, msg, wp, lp) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::is_visible;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP,
    };
    use windows::core::w;

    fn ex_style(h: Hwnd) -> u32 {
        // SAFETY: h is the test's own window.
        unsafe { GetWindowLongPtrW(h.raw(), GWL_EXSTYLE) as u32 }
    }

    #[test]
    fn grab_fraction_scales_with_the_window() {
        let f = fraction(50, 200);
        assert_eq!(f, 2_500);
        assert_eq!((f as f32 / GRAB_SCALE * 300.0) as i32, 75);
        assert_eq!(fraction(10, 0), 0);
    }

    /// Real desktop: a STATIC popup created with `WS_EX_APPWINDOW` gets the widget
    /// ex-styles, keeps them through show/hide and through a wholesale style rewrite (as
    /// winit does it), and is subclassed only once (spike self-test).
    #[test]
    #[ignore]
    fn widget_styles_survive_show_hide_and_rewrite() {
        // SAFETY: creates and destroys a window owned by this test thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(WS_EX_APPWINDOW.0),
                w!("STATIC"),
                w!("scribehook-widget-test"),
                WS_POPUP,
                0,
                0,
                100,
                40,
                None,
                None,
                None,
                None,
            )
        }
        .expect("test window");
        let h = Hwnd::from_raw(hwnd);
        prepare_widget(h, 215);
        let orig = ORIG_WNDPROC.load(Ordering::SeqCst);
        prepare_widget(h, 200);
        assert_eq!(ORIG_WNDPROC.load(Ordering::SeqCst), orig, "subclassed once");
        let ok = |what: &str| {
            let ex = ex_style(h);
            assert_eq!(ex & FORCE_EX, FORCE_EX, "{what}: {ex:#x}");
            assert_eq!(ex & WS_EX_APPWINDOW.0, 0, "{what}: {ex:#x}");
        };
        ok("prepared");
        show(h);
        assert!(is_visible(h));
        ok("shown");
        hide(h);
        assert!(!is_visible(h));
        // SAFETY: h is the test's own window.
        unsafe { SetWindowLongPtrW(hwnd, GWL_EXSTYLE, WS_EX_APPWINDOW.0 as isize) };
        ok("rewritten");
        // SAFETY: h is the test's own window, destroyed on its thread.
        unsafe { DestroyWindow(hwnd) }.expect("destroy");
    }
}
