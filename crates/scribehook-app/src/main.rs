//! ScribeHook desktop app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod probe;

fn main() {
    if std::env::args().any(|a| a == "--probe") {
        std::process::exit(probe::run());
    }
    // The app itself is wired up in Plan 2 Task 9.
    eprintln!("scribehook: the desktop app is not implemented yet; use --probe");
    std::process::exit(2);
}
