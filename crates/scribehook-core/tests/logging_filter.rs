//! Pins the semantics of `DEFAULT_FILTER` (its own file: it needs its own process-wide
//! subscriber).

use scribehook_core::logging::{default_filter, init_logging_with};
use tracing::Level;

#[test]
fn default_filter_keeps_our_targets_and_drops_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    let guard = init_logging_with(dir.path(), default_filter()).unwrap();
    tracing::event!(target: "scribehook_core::x", Level::INFO, "marker core info");
    tracing::event!(target: "scribehook_app", Level::INFO, "marker app info");
    tracing::event!(target: "scribehook_core::x", Level::DEBUG, "marker core debug");
    tracing::event!(target: "reqwest", Level::DEBUG, "marker reqwest debug");
    tracing::event!(target: "wasapi", Level::ERROR, "marker wasapi error");
    drop(guard);

    let mut text = String::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        text.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    assert!(text.contains("marker core info"), "log: {text:?}");
    assert!(text.contains("marker app info"), "log: {text:?}");
    assert!(!text.contains("marker core debug"));
    assert!(!text.contains("marker reqwest debug"));
    assert!(!text.contains("marker wasapi error"));
}
