//! Dev-only `--probe` (run it from a debug build; a release build has no console): re-checks the UI spike's quirks on the current
//! eframe / winit / tray-icon / global-hotkey versions and prints one line per check.
//! Removed in Plan 2 Task 19, once the real app covers every path.
//!
//! Every Win32 call here runs on the UI thread, from eframe's creation callback or from a
//! thread timer that the UI thread's message loop dispatches. Every HWND comes from
//! `EnumWindows` over this process's own windows, so it names a live window of this
//! thread.

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use eframe::egui;
use global_hotkey::GlobalHotKeyManager;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use tray_icon::{TrayIcon, TrayIconBuilder};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

const ROOT_TITLE: &str = "ScribeHook probe root";
const WIDGET_TITLE: &str = "ScribeHook probe widget";
const NEED_EX: u32 = WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0;

static ROOT_PASSES: AtomicU32 = AtomicU32::new(0);
static LOGIC_CALLS: AtomicU32 = AtomicU32::new(0);
static WIDGET_PASSES: AtomicU32 = AtomicU32::new(0);
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static EX_REWRITES: AtomicU32 = AtomicU32::new(0);

fn widget_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("probe-widget")
}

struct Probe {
    ctx: egui::Context,
    step: u32,
    t_step: Instant,
    t_start: Instant,
    lines: Vec<String>,
    /// Rewrites seen while the window flags changed to values that differ from creation.
    rewrites_on_change: u32,
    tray: Option<TrayIcon>,
    hotkeys: Option<GlobalHotKeyManager>,
}

thread_local! {
    static P: RefCell<Option<Probe>> = const { RefCell::new(None) };
}

fn find_own_window(title: &str) -> Option<HWND> {
    struct Find {
        pid: u32,
        title: Vec<u16>,
        found: Option<HWND>,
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
                f.found = Some(hwnd);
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

fn ex_style(h: HWND) -> u32 {
    // SAFETY: h is a live window of this process (module docs).
    unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 }
}

fn set_ex_style(h: HWND, ex: u32) {
    // SAFETY: h is a live window of this process (module docs).
    unsafe { SetWindowLongPtrW(h, GWL_EXSTYLE, ex as isize) };
}

/// Gives the widget the styles the app will force: NOACTIVATE + TOOLWINDOW, no APPWINDOW.
fn force_widget_ex(h: HWND) {
    set_ex_style(h, (ex_style(h) | NEED_EX) & !WS_EX_APPWINDOW.0);
}

fn visible(h: HWND) -> bool {
    // SAFETY: h is a live window of this process (module docs).
    unsafe { IsWindowVisible(h) }.as_bool()
}

fn show(h: HWND, cmd: SHOW_WINDOW_CMD) {
    // SAFETY: h is a live window of this process (module docs).
    unsafe {
        let _ = ShowWindow(h, cmd);
    }
}

/// Counts `GWL_EXSTYLE` rewrites that drop our bits; does not repair them, so the probe
/// sees whether winit still rewrites the style.
unsafe extern "system" fn counting_subclass(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_STYLECHANGING && wp.0 as i32 == GWL_EXSTYLE.0 {
        // SAFETY: for WM_STYLECHANGING, lp points to a STYLESTRUCT.
        let ss = unsafe { &*(lp.0 as *const STYLESTRUCT) };
        if ss.styleOld & NEED_EX == NEED_EX && ss.styleNew & NEED_EX != NEED_EX {
            EX_REWRITES.fetch_add(1, Ordering::Relaxed);
        }
    }
    // SAFETY: ORIG_WNDPROC holds the previous window procedure that SetWindowLongPtrW
    // returned before this subclass was installed: a non-null function pointer stored as
    // isize, and WNDPROC (Option<fn>) has the same size and null niche.
    let orig: WNDPROC = unsafe { std::mem::transmute(ORIG_WNDPROC.load(Ordering::Relaxed)) };
    // SAFETY: forwards the message unchanged to the original procedure of the same window.
    unsafe { CallWindowProcW(orig, h, msg, wp, lp) }
}

fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

/// Sends the widget's three window flags; `creation` = the values it was built with.
fn send_flags(ctx: &egui::Context, creation: bool) {
    let level = if creation {
        egui::WindowLevel::AlwaysOnTop
    } else {
        egui::WindowLevel::Normal
    };
    for cmd in [
        egui::ViewportCommand::WindowLevel(level),
        egui::ViewportCommand::Decorations(!creation),
        egui::ViewportCommand::Resizable(!creation),
    ] {
        ctx.send_viewport_cmd_to(widget_id(), cmd);
    }
    ctx.request_repaint_of(widget_id());
}

/// One probe step; `Some(code)` ends the run.
fn step(p: &mut Probe) -> Option<i32> {
    let el = p.t_step.elapsed();
    if p.t_start.elapsed() > Duration::from_secs(60) {
        p.lines.push(format!("TIMEOUT at step {}", p.step));
        return Some(1);
    }
    let next = |p: &mut Probe, s: u32| {
        p.step = s;
        p.t_step = Instant::now();
    };
    let root = find_own_window(ROOT_TITLE);
    let widget = find_own_window(WIDGET_TITLE);
    if p.step > 0 && widget.is_none() {
        p.lines
            .push(format!("widget window lost at step {}", p.step));
        return Some(1);
    }
    match p.step {
        // Startup: both windows exist and the root has painted a few frames.
        0 => {
            if let (Some(r), Some(w)) = (root, widget)
                && ROOT_PASSES.load(Ordering::Relaxed) >= 3
            {
                p.lines.push(format!(
                    "Q7 root shown after first frame despite with_visible(false): {}",
                    yes_no(visible(r))
                ));
                let ex = ex_style(w);
                p.lines.push(format!(
                    "Q4 widget has WS_EX_APPWINDOW with with_taskbar(false): {}",
                    yes_no(ex & WS_EX_APPWINDOW.0 != 0)
                ));
                p.lines.push(format!(
                    "Q3 widget created with NOACTIVATE|TOOLWINDOW by winit alone: {}",
                    yes_no(ex & NEED_EX == NEED_EX)
                ));
                p.lines.push(format!(
                    "Q5 widget visible after creation with with_visible(false): {}",
                    yes_no(visible(w))
                ));
                show(r, SW_HIDE);
                force_widget_ex(w);
                // SAFETY: w is a live window of this thread; counting_subclass forwards
                // every message to the procedure stored in ORIG_WNDPROC.
                unsafe {
                    let prev = SetWindowLongPtrW(
                        w,
                        GWLP_WNDPROC,
                        counting_subclass as *const () as usize as isize,
                    );
                    ORIG_WNDPROC.store(prev, Ordering::Relaxed);
                }
                WIDGET_PASSES.store(0, Ordering::Relaxed);
                show(w, SW_SHOWNOACTIVATE);
                p.ctx.request_repaint_of(widget_id());
                next(p, 1);
            } else if el > Duration::from_secs(10) {
                p.lines
                    .push(format!("startup failed: root={root:?} widget={widget:?}"));
                return Some(1);
            }
        }
        // Widget shown through Win32 while the root is hidden: does it paint?
        1 if el > Duration::from_millis(700) => {
            p.lines.push(format!(
                "Q2a widget (deferred) runs egui passes after a Win32 show while the root is hidden: {} ({} passes)",
                yes_no(WIDGET_PASSES.load(Ordering::Relaxed) > 0),
                WIDGET_PASSES.load(Ordering::Relaxed)
            ));
            // Real flag changes: winit skips commands that do not change its state.
            EX_REWRITES.store(0, Ordering::Relaxed);
            send_flags(&p.ctx, false);
            next(p, 2);
        }
        2 if el > Duration::from_millis(700) => {
            p.rewrites_on_change = EX_REWRITES.load(Ordering::Relaxed);
            send_flags(&p.ctx, true);
            next(p, 3);
        }
        3 if el > Duration::from_millis(700) => {
            let w = widget?;
            p.lines.push(format!(
                "Q3 WindowLevel/Decorations/Resizable changes: rewrites dropping NOACTIVATE/TOOLWINDOW: {} (changing away), {} (changing back); NOACTIVATE now: {}",
                p.rewrites_on_change,
                EX_REWRITES.load(Ordering::Relaxed),
                yes_no(ex_style(w) & WS_EX_NOACTIVATE.0 != 0)
            ));
            force_widget_ex(w);
            show(w, SW_HIDE);
            LOGIC_CALLS.store(0, Ordering::Relaxed);
            WIDGET_PASSES.store(0, Ordering::Relaxed);
            let ctx = p.ctx.clone();
            std::thread::spawn(move || {
                for _ in 0..10 {
                    std::thread::sleep(Duration::from_millis(100));
                    ctx.request_repaint();
                    ctx.request_repaint_of(widget_id());
                }
            });
            next(p, 4);
        }
        // Everything hidden: does App::logic run on request_repaint from another thread?
        4 if el > Duration::from_millis(1500) => {
            p.lines.push(format!(
                "Q2b App::logic runs while all windows are hidden: {} ({} calls for 10 requests)",
                yes_no(LOGIC_CALLS.load(Ordering::Relaxed) > 0),
                LOGIC_CALLS.load(Ordering::Relaxed)
            ));
            p.lines.push(format!(
                "Q2c hidden widget runs egui passes when asked to repaint: {} ({} passes for 10 requests)",
                yes_no(WIDGET_PASSES.load(Ordering::Relaxed) > 0),
                WIDGET_PASSES.load(Ordering::Relaxed)
            ));
            EX_REWRITES.store(0, Ordering::Relaxed);
            p.ctx
                .send_viewport_cmd_to(widget_id(), egui::ViewportCommand::Visible(true));
            p.ctx.request_repaint_of(widget_id());
            p.ctx.request_repaint();
            next(p, 5);
        }
        // ViewportCommand::Visible(true) to a hidden widget: applied, and at what cost?
        5 if el > Duration::from_millis(1500) => {
            let w = widget?;
            p.lines.push(format!(
                "Q2d ViewportCommand::Visible(true) shows a hidden deferred widget: {}",
                yes_no(visible(w))
            ));
            p.lines.push(format!(
                "Q3b ViewportCommand::Visible(true): rewrites dropping NOACTIVATE/TOOLWINDOW: {}; NOACTIVATE now: {}",
                EX_REWRITES.load(Ordering::Relaxed),
                yes_no(ex_style(w) & WS_EX_NOACTIVATE.0 != 0)
            ));
            show(w, SW_HIDE);
            return Some(0);
        }
        _ => {}
    }
    None
}

/// Thread-timer callback; the UI thread's message loop calls it, so it runs on that thread.
unsafe extern "system" fn tick(_: HWND, _: u32, _: usize, _: u32) {
    let done = P.with(|p| p.borrow_mut().as_mut().and_then(step));
    if let Some(code) = done {
        P.with(|p| {
            if let Some(mut p) = p.borrow_mut().take() {
                for l in &p.lines {
                    println!("{l}");
                }
                p.tray.take(); // removes the icon before exit
                p.hotkeys.take();
            }
        });
        std::process::exit(code);
    }
}

struct ProbeApp;

impl eframe::App for ProbeApp {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        LOGIC_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ROOT_PASSES.fetch_add(1, Ordering::Relaxed);
        ui.label("probe root");
        ui.ctx().show_viewport_deferred(
            widget_id(),
            egui::ViewportBuilder::default()
                .with_title(WIDGET_TITLE)
                .with_inner_size([254.0, 80.0])
                .with_position([40.0, 40.0])
                .with_decorations(false)
                .with_resizable(false)
                .with_window_level(egui::WindowLevel::AlwaysOnTop)
                .with_taskbar(false)
                .with_active(false)
                .with_visible(false),
            |ui, _class| {
                WIDGET_PASSES.fetch_add(1, Ordering::Relaxed);
                ui.label("probe widget");
            },
        );
        if ROOT_PASSES.load(Ordering::Relaxed) < 5 {
            ui.ctx().request_repaint();
        }
    }
}

/// A flat placeholder; the real tray icons come in Task 10.
fn tray_icon() -> tray_icon::Icon {
    let rgba = [200u8, 40, 40, 255].repeat(16 * 16);
    tray_icon::Icon::from_rgba(rgba, 16, 16).expect("valid icon")
}

/// Runs the probe; returns the process exit code.
pub fn run() -> i32 {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(ROOT_TITLE)
            .with_inner_size([320.0, 120.0])
            .with_visible(false),
        ..Default::default()
    };
    let result = eframe::run_native(
        ROOT_TITLE,
        options,
        Box::new(|cc| {
            let tray = TrayIconBuilder::new()
                .with_tooltip("ScribeHook probe")
                .with_icon(tray_icon())
                .build();
            println!("tray-icon builds: {}", yes_no(tray.is_ok()));
            let hotkeys = GlobalHotKeyManager::new().ok();
            let reg = hotkeys.as_ref().map(|m| {
                m.register(HotKey::new(
                    Some(Modifiers::CONTROL | Modifiers::ALT),
                    Code::KeyR,
                ))
            });
            println!(
                "global-hotkey registers Ctrl+Alt+R: {}",
                yes_no(matches!(reg, Some(Ok(()))))
            );
            P.with(|p| {
                *p.borrow_mut() = Some(Probe {
                    ctx: cc.egui_ctx.clone(),
                    step: 0,
                    t_step: Instant::now(),
                    t_start: Instant::now(),
                    lines: Vec::new(),
                    rewrites_on_change: 0,
                    tray: tray.ok(),
                    hotkeys,
                })
            });
            // SAFETY: a thread timer with a callback; the UI thread's message loop
            // dispatches it, so `tick` runs on this thread with access to `P`.
            unsafe {
                SetTimer(None, 0, 50, Some(tick));
            }
            Ok(Box::new(ProbeApp))
        }),
    );
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("eframe failed: {e}");
            1
        }
    }
}
