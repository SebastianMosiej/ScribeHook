//! Window positions (spec §6.7): restore a saved placement only when it still fits a
//! connected monitor, otherwise fall back to a default. Everything is in physical pixels:
//! the app is per-monitor DPI aware, so call these only after the event loop exists
//! (winit sets the awareness).

use std::collections::BTreeMap;
use std::time::Instant;

use super::Hwnd;
use crate::debounce::{Debouncer, SAVE_DELAY};
use scribehook_core::settings::WindowPlacement;
use windows::Win32::Foundation::{LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, IsIconic, IsZoomed, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
};
use windows::core::BOOL;

/// A rectangle in physical screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub w: i32,
    /// Height.
    pub h: i32,
}

impl Rect {
    /// Width × height; 0 for an empty rectangle.
    pub fn area(&self) -> i64 {
        i64::from(self.w.max(0)) * i64::from(self.h.max(0))
    }

    /// The area both rectangles cover. Computed in i64, so coordinates from a corrupt
    /// settings file cannot overflow.
    pub fn intersection_area(&self, other: &Rect) -> i64 {
        let span = |a: i32, aw: i32, b: i32, bw: i32| {
            let end = (i64::from(a) + i64::from(aw)).min(i64::from(b) + i64::from(bw));
            (end - i64::from(a).max(i64::from(b))).max(0)
        };
        span(self.x, self.w, other.x, other.w) * span(self.y, self.h, other.y, other.h)
    }

    fn from_win(r: RECT) -> Self {
        Self {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        }
    }

    /// The placement to save for this rect on `monitor`.
    pub fn to_placement(self, monitor: String) -> WindowPlacement {
        WindowPlacement {
            x: self.x,
            y: self.y,
            w: u32::try_from(self.w).unwrap_or(0),
            h: u32::try_from(self.h).unwrap_or(0),
            monitor,
        }
    }
}

fn dim(v: u32) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

/// A connected monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    /// Device name such as `\\.\DISPLAY1`. Usually stable, but Windows can renumber it
    /// when displays are reconnected; `restore` then falls back to the default.
    pub id: String,
    /// Work area: the monitor without the taskbar.
    pub work: Rect,
}

/// The saved position at `size`, if its monitor is still connected and at least half of
/// the window lies inside that monitor's work area; otherwise `default`. The size is the
/// caller's (the widget has a fixed size; the main window passes its saved size).
pub fn restore(
    saved: Option<&WindowPlacement>,
    size: (u32, u32),
    monitors: &[MonitorInfo],
    default: Rect,
) -> Rect {
    let Some(saved) = saved else {
        return default;
    };
    let Some(mon) = monitors.iter().find(|m| m.id == saved.monitor) else {
        return default;
    };
    let rect = Rect {
        x: saved.x,
        y: saved.y,
        w: dim(size.0),
        h: dim(size.1),
    };
    if rect.area() > 0 && mon.work.intersection_area(&rect) * 2 >= rect.area() {
        rect
    } else {
        default
    }
}

/// The widget's default place: the bottom-right corner of `work`, `margin` pixels in.
pub fn widget_default(work: Rect, size: (u32, u32), margin: i32) -> Rect {
    let (w, h) = (dim(size.0), dim(size.1));
    Rect {
        x: work
            .x
            .saturating_add(work.w)
            .saturating_sub(w)
            .saturating_sub(margin),
        y: work
            .y
            .saturating_add(work.h)
            .saturating_sub(h)
            .saturating_sub(margin),
        w,
        h,
    }
}

fn monitor_info(h: HMONITOR) -> Option<MonitorInfo> {
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `mi` is a MONITORINFOEXW with cbSize set, which GetMonitorInfoW accepts
    // through a MONITORINFO pointer (its first field).
    let ok = unsafe { GetMonitorInfoW(h, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO) };
    if !ok.as_bool() {
        return None;
    }
    let len = mi
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(mi.szDevice.len());
    Some(MonitorInfo {
        id: String::from_utf16_lossy(&mi.szDevice[..len]),
        work: Rect::from_win(mi.monitorInfo.rcWork),
    })
}

/// Every connected monitor.
pub fn monitors() -> Vec<MonitorInfo> {
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        // SAFETY: lp is the `&mut Vec` passed to the synchronous EnumDisplayMonitors call
        // below, which outlives every callback.
        let out = unsafe { &mut *(lp.0 as *mut Vec<MonitorInfo>) };
        if let Some(m) = monitor_info(h) {
            out.push(m);
        }
        true.into()
    }
    let mut out: Vec<MonitorInfo> = Vec::new();
    // SAFETY: `out` outlives the synchronous call that passes it to `cb`.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// The primary monitor (the default place of every window).
pub fn primary_monitor() -> Option<MonitorInfo> {
    // SAFETY: no preconditions; MONITOR_DEFAULTTOPRIMARY always returns a monitor.
    let h = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    monitor_info(h)
}

/// The primary monitor's work area; a 1024×768 area at the origin if it cannot be read.
pub fn primary_work_area() -> Rect {
    primary_monitor().map(|m| m.work).unwrap_or(Rect {
        x: 0,
        y: 0,
        w: 1024,
        h: 768,
    })
}

/// The window's rect in screen pixels (what [`set_rect`] takes back); `None` while it is
/// minimised or maximised.
pub fn window_rect(h: Hwnd) -> Option<Rect> {
    // Not GetWindowPlacement: its normal-position rect is in workspace coordinates for
    // framed windows, off from screen coordinates by the taskbar. A minimised or
    // maximised place is not one to remember.
    // SAFETY: any handle; a stale one only answers false.
    if unsafe { IsIconic(h.raw()).as_bool() || IsZoomed(h.raw()).as_bool() } {
        return None;
    }
    let mut r = RECT::default();
    // SAFETY: `r` is a local; a stale handle fails harmlessly.
    unsafe { GetWindowRect(h.raw(), &mut r) }.ok()?;
    Some(Rect::from_win(r))
}

/// The id of the monitor the window is on (the nearest one if it is off-screen).
pub fn monitor_id_of(h: Hwnd) -> Option<String> {
    // SAFETY: any handle; MONITOR_DEFAULTTONEAREST always returns a monitor.
    let m = unsafe { MonitorFromWindow(h.raw(), MONITOR_DEFAULTTONEAREST) };
    monitor_info(m).map(|m| m.id)
}

/// The placement to save for the window, or `None` if it cannot be read.
pub fn current_placement(h: Hwnd) -> Option<WindowPlacement> {
    Some(window_rect(h)?.to_placement(monitor_id_of(h)?))
}

/// Moves (and, when `resize`, sizes) the window without activating it or changing its
/// z-order. Use it before the first show to restore a placement in physical pixels.
pub fn set_rect(h: Hwnd, r: Rect, resize: bool) {
    let flags = if resize {
        SWP_NOACTIVATE | SWP_NOZORDER
    } else {
        SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE
    };
    // SAFETY: any handle; fails harmlessly on a stale one.
    unsafe {
        let _ = SetWindowPos(h.raw(), None, r.x, r.y, r.w, r.h, flags);
    }
}

/// The window size in pixels; 0 for a negative extent.
pub fn size_of(r: Rect) -> (u32, u32) {
    (
        u32::try_from(r.w).unwrap_or(0),
        u32::try_from(r.h).unwrap_or(0),
    )
}

/// The smallest saved width or height given back to a resizable window: a smaller one
/// (a damaged file) keeps the window's own size.
const MIN_RESTORED_SIDE: u32 = 120;

/// Puts the window, before it is first shown, at `saved` when that still fits a monitor,
/// otherwise at `fallback(current rect)`. With `resize` the saved size comes back too,
/// else the window keeps its own. `false` when the window's rect cannot be read
/// (minimised): nothing was done.
pub fn restore_window(
    h: Hwnd,
    saved: Option<&WindowPlacement>,
    resize: bool,
    fallback: impl FnOnce(Rect) -> Rect,
) -> bool {
    let Some(cur) = window_rect(h) else {
        return false;
    };
    let size = match saved {
        Some(s) if resize && s.w >= MIN_RESTORED_SIDE && s.h >= MIN_RESTORED_SIDE => (s.w, s.h),
        _ => size_of(cur),
    };
    let rect = restore(saved, size, &monitors(), fallback(cur));
    if rect != cur {
        set_rect(h, rect, resize);
    }
    true
}

/// Where the remembered windows are, and whether that changed since the last save
/// (§6.7: saved once moves and resizes have been quiet for [`SAVE_DELAY`]).
#[derive(Debug)]
pub struct Tracker {
    seen: BTreeMap<String, WindowPlacement>,
    unsaved: bool,
    quiet: Debouncer,
}

impl Default for Tracker {
    fn default() -> Self {
        Self {
            seen: BTreeMap::new(),
            unsaved: false,
            quiet: Debouncer::new(SAVE_DELAY),
        }
    }
}

impl Tracker {
    /// Records where `key` is at `now`. Its first sight is not a change (it is where it
    /// was restored, or its default).
    pub fn observe(&mut self, key: &str, p: WindowPlacement, now: Instant) {
        match self.seen.get(key) {
            Some(old) if *old == p => {}
            Some(_) => {
                self.seen.insert(key.to_owned(), p);
                self.mark_changed(now);
            }
            None => {
                self.seen.insert(key.to_owned(), p);
            }
        }
    }

    /// Something else saved along with the placements changed (the last tab).
    pub fn mark_changed(&mut self, now: Instant) {
        self.unsaved = true;
        self.quiet.touch(now);
    }

    /// The save of what [`take`](Self::take) gave failed: try again at the next flush or
    /// change (not on a timer, which would only fail again every half second).
    pub fn retry(&mut self) {
        self.unsaved = true;
    }

    /// Forgets `key` (its saved place was removed, or its window is gone).
    pub fn forget(&mut self, key: &str) {
        self.seen.remove(key);
    }

    /// The placements to save: once changes have been quiet long enough, or at once
    /// with `flush` (a window about to go, the app about to exit); `None` when nothing
    /// changed.
    pub fn take(&mut self, now: Instant, flush: bool) -> Option<BTreeMap<String, WindowPlacement>> {
        let quiet = self.quiet.due(now);
        if self.unsaved && (quiet || flush) {
            self.unsaved = false;
            // A flush ahead of the timer: the timer has nothing left to save.
            self.quiet = Debouncer::new(SAVE_DELAY);
            Some(self.seen.clone())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(x: i32) -> WindowPlacement {
        Rect {
            x,
            y: 0,
            w: 100,
            h: 50,
        }
        .to_placement("M1".into())
    }

    #[test]
    fn first_sight_is_not_a_change() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.observe("main", at(0), t0);
        assert_eq!(t.take(t0 + SAVE_DELAY * 2, false), None);
        assert_eq!(t.take(t0, true), None, "nothing to flush either");
    }

    #[test]
    fn placements_are_saved_after_a_quiet_period() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.observe("widget", at(0), t0);
        t.observe("widget", at(10), t0);
        t.observe("widget", at(20), t0 + Duration::from_millis(100));
        assert_eq!(
            t.take(t0 + Duration::from_millis(200), false),
            None,
            "still moving"
        );

        let saved = t.take(t0 + Duration::from_millis(100) + SAVE_DELAY, false);
        assert_eq!(saved.unwrap().get("widget"), Some(&at(20)));
        assert_eq!(t.take(t0 + SAVE_DELAY * 4, false), None, "saved once");
    }

    #[test]
    fn flush_saves_without_waiting() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.observe("main", at(0), t0);
        t.observe("main", at(30), t0);
        assert_eq!(t.take(t0, true).unwrap().get("main"), Some(&at(30)));
    }

    #[test]
    fn forgotten_window_is_not_saved() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.observe("widget", at(0), t0);
        t.forget("widget");
        t.mark_changed(t0);
        assert_eq!(t.take(t0, true).unwrap().get("widget"), None);
    }

    #[test]
    fn failed_save_is_retried_at_the_next_flush() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.observe("main", at(0), t0);
        t.observe("main", at(40), t0);
        assert!(t.take(t0, true).is_some());
        t.retry();
        assert_eq!(t.take(t0 + SAVE_DELAY * 2, false), None, "no retry loop");
        assert_eq!(t.take(t0, true).unwrap().get("main"), Some(&at(40)));
    }
    fn mon(id: &str, x: i32, y: i32, w: i32, h: i32) -> MonitorInfo {
        MonitorInfo {
            id: id.into(),
            work: Rect { x, y, w, h },
        }
    }

    fn saved(x: i32, y: i32, monitor: &str) -> WindowPlacement {
        WindowPlacement {
            x,
            y,
            w: 100,
            h: 100,
            monitor: monitor.into(),
        }
    }

    const DEFAULT: Rect = Rect {
        x: 1,
        y: 2,
        w: 100,
        h: 100,
    };

    #[test]
    fn restore_uses_saved_on_same_monitor() {
        let mons = [mon("A", 0, 0, 1920, 1040), mon("B", 1920, 0, 1920, 1040)];
        let r = restore(Some(&saved(2000, 50, "B")), (100, 100), &mons, DEFAULT);
        assert_eq!(
            r,
            Rect {
                x: 2000,
                y: 50,
                w: 100,
                h: 100
            }
        );
    }

    #[test]
    fn restore_uses_requested_size_not_saved_size() {
        let mons = [mon("A", 0, 0, 1920, 1040)];
        let r = restore(Some(&saved(10, 10, "A")), (254, 80), &mons, DEFAULT);
        assert_eq!((r.w, r.h), (254, 80));
    }

    #[test]
    fn restore_falls_back_when_monitor_gone_or_nothing_saved() {
        let mons = [mon("A", 0, 0, 1920, 1040)];
        assert_eq!(
            restore(Some(&saved(10, 10, "B")), (100, 100), &mons, DEFAULT),
            DEFAULT
        );
        assert_eq!(restore(None, (100, 100), &mons, DEFAULT), DEFAULT);
    }

    #[test]
    fn restore_falls_back_when_mostly_off_screen() {
        let mons = [mon("A", 0, 0, 1000, 1000)];
        // 49 of 100 columns visible → default; 50 visible → kept.
        assert_eq!(
            restore(Some(&saved(951, 10, "A")), (100, 100), &mons, DEFAULT),
            DEFAULT
        );
        assert_eq!(
            restore(Some(&saved(950, 10, "A")), (100, 100), &mons, DEFAULT).x,
            950
        );
    }

    #[test]
    fn restore_survives_corrupt_coordinates() {
        let mons = [mon("A", 0, 0, 1000, 1000)];
        for (x, y) in [
            (i32::MAX, 0),
            (i32::MIN, 0),
            (0, i32::MAX),
            (i32::MAX, i32::MIN),
        ] {
            assert_eq!(
                restore(Some(&saved(x, y, "A")), (u32::MAX, 100), &mons, DEFAULT),
                DEFAULT,
                "{x},{y}"
            );
        }
    }

    #[test]
    fn widget_default_bottom_right_inside_work_area() {
        let work = Rect {
            x: 1920,
            y: 0,
            w: 1920,
            h: 1040,
        };
        let r = widget_default(work, (254, 80), 16);
        assert_eq!(
            r,
            Rect {
                x: 1920 + 1920 - 254 - 16,
                y: 1040 - 80 - 16,
                w: 254,
                h: 80
            }
        );
        assert_eq!(work.intersection_area(&r), r.area());
    }

    #[test]
    fn rect_to_placement_and_back() {
        let r = Rect {
            x: -5,
            y: 7,
            w: 300,
            h: 200,
        };
        let p = r.to_placement("M".into());
        let mons = [mon("M", -100, 0, 1000, 1000)];
        assert_eq!(restore(Some(&p), (p.w, p.h), &mons, DEFAULT), r);
    }

    /// Real desktop: the primary monitor is among the listed ones.
    #[test]
    #[ignore]
    fn primary_monitor_is_listed() {
        let all = monitors();
        assert!(!all.is_empty());
        let p = primary_monitor().expect("a primary monitor");
        assert!(all.contains(&p));
        assert!(p.work.area() > 0);
    }
}
