//! Dev-only `--probe`: re-checks the UI spike's quirks on the current eframe / winit /
//! tray-icon / global-hotkey versions and prints one line per check. Removed in Plan 2
//! Task 19, once the real app covers every path.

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
    _tray: Option<TrayIcon>,
    _hotkeys: Option<GlobalHotKeyManager>,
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
        // SAFETY: lp is the &mut Find passed to EnumWindows below, alive for the call.
        let f = unsafe { &mut *(lp.0 as *mut Find) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == f.pid {
            let mut buf = [0u16; 256];
            let n = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
            if buf[..n] == f.title[..] {
                f.found = Some(hwnd);
                return false.into();
            }
        }
        true.into()
    }
    let mut f = Find {
        pid: unsafe { GetCurrentProcessId() },
        title: title.encode_utf16().collect(),
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut f as *mut Find as isize));
    }
    f.found
}

fn ex_style(h: HWND) -> u32 {
    unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 }
}

fn visible(h: HWND) -> bool {
    unsafe { IsWindowVisible(h) }.as_bool()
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
    // SAFETY: ORIG_WNDPROC holds the previous window procedure returned by SetWindowLongPtrW.
    let orig: WNDPROC = unsafe { std::mem::transmute(ORIG_WNDPROC.load(Ordering::Relaxed)) };
    unsafe { CallWindowProcW(orig, h, msg, wp, lp) }
}

fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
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
                unsafe {
                    let _ = ShowWindow(r, SW_HIDE);
                    SetWindowLongPtrW(
                        w,
                        GWL_EXSTYLE,
                        ((ex | NEED_EX) & !WS_EX_APPWINDOW.0) as isize,
                    );
                    let prev = SetWindowLongPtrW(
                        w,
                        GWLP_WNDPROC,
                        counting_subclass as *const () as usize as isize,
                    );
                    ORIG_WNDPROC.store(prev, Ordering::Relaxed);
                    let _ = ShowWindow(w, SW_SHOWNOACTIVATE);
                }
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
                "Q2a widget (deferred) runs egui passes while shown and the root is hidden: {}",
                yes_no(WIDGET_PASSES.load(Ordering::Relaxed) > 0)
            ));
            // Change window flags through egui, as the spike's --egui-visibility mode did.
            p.ctx.send_viewport_cmd_to(
                widget_id(),
                egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop),
            );
            p.ctx
                .send_viewport_cmd_to(widget_id(), egui::ViewportCommand::Decorations(false));
            p.ctx
                .send_viewport_cmd_to(widget_id(), egui::ViewportCommand::Resizable(false));
            p.ctx.request_repaint_of(widget_id());
            next(p, 2);
        }
        2 if el > Duration::from_millis(700) => {
            let w = widget.expect("widget exists");
            let ex = ex_style(w);
            p.lines.push(format!(
                "Q3 winit rewrote GWL_EXSTYLE and dropped NOACTIVATE/TOOLWINDOW: {} (rewrites seen: {}, NOACTIVATE now: {})",
                yes_no(EX_REWRITES.load(Ordering::Relaxed) > 0),
                EX_REWRITES.load(Ordering::Relaxed),
                yes_no(ex & WS_EX_NOACTIVATE.0 != 0)
            ));
            unsafe {
                let _ = ShowWindow(w, SW_HIDE);
            }
            LOGIC_CALLS.store(0, Ordering::Relaxed);
            WIDGET_PASSES.store(0, Ordering::Relaxed);
            let ctx = p.ctx.clone();
            std::thread::spawn(move || {
                for _ in 0..10 {
                    std::thread::sleep(Duration::from_millis(100));
                    ctx.request_repaint();
                }
            });
            next(p, 3);
        }
        // Everything hidden: does App::logic run on request_repaint from another thread?
        3 if el > Duration::from_millis(1500) => {
            p.lines.push(format!(
                "Q2b App::logic runs while all windows are hidden: {} ({} calls for 10 requests)",
                yes_no(LOGIC_CALLS.load(Ordering::Relaxed) > 0),
                LOGIC_CALLS.load(Ordering::Relaxed)
            ));
            p.lines.push(format!(
                "Q2c hidden widget ran egui passes: {}",
                yes_no(WIDGET_PASSES.load(Ordering::Relaxed) > 0)
            ));
            p.ctx
                .send_viewport_cmd_to(widget_id(), egui::ViewportCommand::Visible(true));
            p.ctx.request_repaint_of(widget_id());
            p.ctx.request_repaint();
            next(p, 4);
        }
        // ViewportCommand::Visible(true) to a hidden widget: applied?
        4 if el > Duration::from_millis(1500) => {
            let w = widget.expect("widget exists");
            p.lines.push(format!(
                "Q2d ViewportCommand::Visible(true) shows a hidden deferred widget: {}",
                yes_no(visible(w))
            ));
            p.lines.push(format!(
                "Q3b after ViewportCommand::Visible: GWL_EXSTYLE rewrites dropping NOACTIVATE/TOOLWINDOW: {} (NOACTIVATE now: {})",
                EX_REWRITES.load(Ordering::Relaxed),
                yes_no(ex_style(w) & WS_EX_NOACTIVATE.0 != 0)
            ));
            unsafe {
                let _ = ShowWindow(w, SW_HIDE);
            }
            p.lines.push(
                "Q8 deferred viewport HWND: not exposed by eframe (its callback gets only &mut Ui); found by EnumWindows (PID + title)"
                    .to_owned(),
            );
            return Some(0);
        }
        _ => {}
    }
    None
}

unsafe extern "system" fn tick(_: HWND, _: u32, _: usize, _: u32) {
    let done = P.with(|p| p.borrow_mut().as_mut().and_then(step));
    if let Some(code) = done {
        P.with(|p| {
            if let Some(mut p) = p.borrow_mut().take() {
                for l in &p.lines {
                    println!("{l}");
                }
                p._tray.take(); // removes the icon before exit
                p._hotkeys.take();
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
                    _tray: tray.ok(),
                    _hotkeys: hotkeys,
                })
            });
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
