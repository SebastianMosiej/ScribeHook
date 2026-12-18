//! Window positions (spec §6.7): restore a saved placement only when it still fits a
//! connected monitor, otherwise fall back to a default; save after a quiet period.
//! Everything is in physical pixels (the app is per-monitor DPI aware).

use scribehook_core::settings::WindowPlacement;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MONITORINFOEXW, MonitorFromPoint,
};
use windows::core::BOOL;

/// How long placement changes must be quiet before they are saved (§6.7: ~500 ms).
pub const SAVE_DELAY: Duration = Duration::from_millis(500);

/// A rectangle in physical screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    /// Width × height; 0 for an empty rectangle.
    pub fn area(&self) -> i64 {
        i64::from(self.w.max(0)) * i64::from(self.h.max(0))
    }

    /// The area both rectangles cover.
    pub fn intersection_area(&self, other: &Rect) -> i64 {
        let w = (self.x + self.w).min(other.x + other.w) - self.x.max(other.x);
        let h = (self.y + self.h).min(other.y + other.h) - self.y.max(other.y);
        i64::from(w.max(0)) * i64::from(h.max(0))
    }

    fn from_win(r: RECT) -> Self {
        Self {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        }
    }
}

/// A connected monitor: its device name (stable across runs while the same output is
/// used) and its work area (without the taskbar).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    pub id: String,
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
        w: i32::try_from(size.0).unwrap_or(i32::MAX),
        h: i32::try_from(size.1).unwrap_or(i32::MAX),
    };
    if rect.area() > 0 && mon.work.intersection_area(&rect) * 2 >= rect.area() {
        rect
    } else {
        default
    }
}

/// The widget's default place: the bottom-right corner of `work`, `margin` pixels in.
pub fn widget_default(work: Rect, size: (u32, u32), margin: i32) -> Rect {
    let (w, h) = (size.0 as i32, size.1 as i32);
    Rect {
        x: work.x + work.w - w - margin,
        y: work.y + work.h - h - margin,
        w,
        h,
    }
}

/// Fires once after [`touch`](Self::touch) calls have been quiet for the delay.
#[derive(Debug, Clone)]
pub struct Debouncer {
    delay: Duration,
    last: Option<Instant>,
}

impl Debouncer {
    pub fn new(delay: Duration) -> Self {
        Self { delay, last: None }
    }

    /// Records a change.
    pub fn touch(&mut self, now: Instant) {
        self.last = Some(now);
    }

    /// True once when `delay` has passed since the last touch; then false until the next
    /// touch.
    pub fn due(&mut self, now: Instant) -> bool {
        match self.last {
            Some(t) if now.duration_since(t) >= self.delay => {
                self.last = None;
                true
            }
            _ => false,
        }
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
#[cfg(test)]
mod tests {
    use super::*;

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
    fn restore_falls_back_when_monitor_gone() {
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
    fn debouncer_fires_once_after_quiet_period() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(SAVE_DELAY);
        assert!(!d.due(t0), "nothing touched yet");
        d.touch(t0);
        d.touch(t0 + Duration::from_millis(300));
        assert!(
            !d.due(t0 + Duration::from_millis(700)),
            "300 + 500 not reached"
        );
        assert!(d.due(t0 + Duration::from_millis(800)));
        assert!(!d.due(t0 + Duration::from_millis(900)), "fires once");
    }

    #[test]
    fn primary_monitor_is_listed() {
        let all = monitors();
        assert!(!all.is_empty());
        let p = primary_monitor().expect("a primary monitor");
        assert!(all.contains(&p));
        assert!(p.work.area() > 0);
    }
}
