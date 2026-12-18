//! The main pump: a Win32 timer on the UI thread that asks eframe for a pass every
//! [`PERIOD`], so `App::logic` keeps running (tray sync, UI events) while every window is
//! hidden. eframe throttles passes of a hidden window; the pump keeps them coming.

use std::cell::RefCell;
use std::time::Duration;

use eframe::egui;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

/// How often the pump asks for a pass.
pub const PERIOD: Duration = Duration::from_millis(100);

thread_local! {
    /// The context the timer repaints; set while a [`MainPump`] lives on this thread.
    static PUMPED: RefCell<Option<egui::Context>> = const { RefCell::new(None) };
}

/// The running timer; dropping it stops the timer. Create it on the UI thread: Windows
/// runs the callback from that thread's message loop.
pub struct MainPump {
    id: usize,
}

impl MainPump {
    /// Starts the timer, or `None` if Windows refuses it (then passes come only from
    /// repaint requests).
    pub fn start(ctx: &egui::Context) -> Option<Self> {
        PUMPED.with(|p| *p.borrow_mut() = Some(ctx.clone()));
        let ms = u32::try_from(PERIOD.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: a thread timer (no window) with a callback that touches only this
        // thread's PUMPED; KillTimer in Drop ends it.
        let id = unsafe { SetTimer(None, 0, ms, Some(on_timer)) };
        if id == 0 {
            tracing::warn!("main pump timer not started");
            PUMPED.with(|p| *p.borrow_mut() = None);
            return None;
        }
        Some(Self { id })
    }
}

impl Drop for MainPump {
    fn drop(&mut self) {
        // SAFETY: the id came from SetTimer on this thread.
        unsafe {
            let _ = KillTimer(None, self.id);
        }
        PUMPED.with(|p| *p.borrow_mut() = None);
    }
}

/// The timer callback: request a pass. Runs on the UI thread from its message loop.
unsafe extern "system" fn on_timer(_: HWND, _: u32, _: usize, _: u32) {
    PUMPED.with(|p| {
        // try_borrow: skip a tick rather than panic if start or drop is mid-update.
        if let Ok(p) = p.try_borrow()
            && let Some(ctx) = p.as_ref()
        {
            ctx.request_repaint();
        }
    });
}
