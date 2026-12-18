//! The panic hook logs where a panic happened, never its message (which can quote note
//! text, paths or responses). Its own test binary: the hook is process-wide.

use scribehook_core::logging::{default_filter, init_logging_with};

#[test]
fn a_panic_is_logged_by_location_without_its_message() {
    let dir = tempfile::tempdir().unwrap();
    let guard = init_logging_with(dir.path(), default_filter()).unwrap();
    scribehook_app::panic::install();

    let worker = std::thread::Builder::new()
        .name("worker".into())
        .spawn(|| panic!("transcript: SENTINEL-NOTE-TEXT"))
        .unwrap();
    assert!(worker.join().is_err());
    drop(guard);

    let mut log = String::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        log.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    assert!(log.contains("panic"), "log: {log:?}");
    assert!(log.contains("panic_hook.rs"), "location missing: {log:?}");
    assert!(log.contains("worker"), "thread missing: {log:?}");
    assert!(
        !log.contains("SENTINEL-NOTE-TEXT"),
        "message logged: {log:?}"
    );
}
