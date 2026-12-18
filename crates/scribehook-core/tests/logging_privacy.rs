//! A verbose filter (as from `RUST_LOG=debug`) never lets privacy-sensitive dependency
//! logs through (its own file: it needs its own process-wide subscriber). The filter is
//! built here, so the test never reads the real environment.

use scribehook_core::logging::{init_logging_with, with_privacy};
use tracing::Level;
use tracing_subscriber::EnvFilter;

#[test]
fn privacy_directives_win_over_a_debug_filter() {
    let dir = tempfile::tempdir().unwrap();
    let guard = init_logging_with(dir.path(), with_privacy(EnvFilter::new("debug"))).unwrap();
    tracing::event!(target: "scribehook_core::x", Level::DEBUG, "marker core debug");
    tracing::event!(target: "wasapi", Level::ERROR, "marker wasapi error");
    tracing::event!(target: "reqwest::connect", Level::DEBUG, "marker reqwest debug");
    tracing::event!(target: "hyper_util::client", Level::DEBUG, "marker hyper_util debug");
    tracing::event!(target: "keyring_core", Level::INFO, "marker keyring info");
    tracing::event!(target: "reqwest", Level::WARN, "marker reqwest warn");
    drop(guard);

    let mut text = String::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        text.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    assert!(text.contains("marker core debug"), "log: {text:?}");
    assert!(text.contains("marker reqwest warn"), "log: {text:?}");
    assert!(!text.contains("marker wasapi error"));
    assert!(!text.contains("marker reqwest debug"));
    assert!(!text.contains("marker hyper_util debug"));
    assert!(!text.contains("marker keyring info"));
}
