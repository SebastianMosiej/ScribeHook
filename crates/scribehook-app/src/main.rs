//! ScribeHook desktop app.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// Not wired up yet: the first consumer is the controller.
#[allow(dead_code)]
mod debounce;
// Not wired up yet: the first consumers are the tray and the widget.
#[allow(dead_code)]
mod i18n;
mod probe;
// Not wired up yet: the widget is the first consumer.
#[allow(dead_code)]
mod theme;
// Not wired up yet: the widget is the first consumer.
#[allow(dead_code)]
mod win;

fn main() {
    // Dev-only flag until Task 19. A release build has no console, so its output is
    // only visible from a debug build.
    if std::env::args().any(|a| a == "--probe") {
        std::process::exit(probe::run());
    }
    // The app itself is wired up in Plan 2 Task 9.
    std::process::exit(2);
}
