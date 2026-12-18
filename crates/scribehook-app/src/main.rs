//! ScribeHook desktop app.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod probe;

fn main() {
    // Dev-only flag. A release build has no console, so its output is
    // only visible from a debug build.
    if std::env::args().any(|a| a == "--probe") {
        std::process::exit(probe::run());
    }
    // The app itself is not wired up yet.
    std::process::exit(2);
}
