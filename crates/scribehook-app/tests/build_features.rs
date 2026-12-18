//! Build features the app cannot work without, checked in its manifest.

/// The app's `Cargo.toml`.
const MANIFEST: &str = include_str!("../Cargo.toml");

/// The `eframe = { ... }` dependency line.
fn eframe_line() -> &'static str {
    MANIFEST
        .lines()
        .find(|l| l.trim_start().starts_with("eframe"))
        .expect("eframe is a dependency")
}

#[test]
fn eframe_has_the_clipboard() {
    // Without it Ctrl+V (and Ctrl+C) do nothing in any text field, e.g. the API key field.
    assert!(
        eframe_line().contains("\"clipboard\""),
        "eframe needs its clipboard feature: {}",
        eframe_line()
    );
}
