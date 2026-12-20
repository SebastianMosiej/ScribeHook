//! ScribeHook desktop app as a library: everything testable lives here; the binary
//! (`main.rs`) only wires it together.

pub mod app;
pub mod autostart;
pub mod controller;
pub mod debounce;
mod glyph;
pub mod hotkey;
pub mod i18n;
pub mod instance;
pub mod notify;
pub mod panic;
pub mod runtime;
pub mod save_flow;
pub mod theme;
pub mod tray;
pub mod ui;
pub mod win;
