//! What the job store logs. Alone in this binary: tracing caches per log statement whether
//! anyone listens, so a test on another thread could hide a statement from the capture.

use scribehook_core::jobs::store::JobStore;

/// A log writer for one test: what `f` logs, as text.
fn logs_of(f: impl FnOnce()) -> String {
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buf = Buf(Arc::new(Mutex::new(Vec::new())));
    let writer = buf.clone();
    let sub = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(sub, f);
    let bytes = buf.0.lock().unwrap().clone();
    String::from_utf8(bytes).unwrap()
}

#[test]
fn the_user_s_own_files_in_the_work_folder_are_not_logged_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let store = JobStore::open(dir.path()).unwrap();
    std::fs::write(dir.path().join("Medical results.pdf"), "x").unwrap();
    std::fs::create_dir(dir.path().join("Holiday photos")).unwrap();
    let logs = logs_of(|| {
        store.load_all().unwrap();
    });
    assert!(!logs.contains("Medical"), "{logs}");
    assert!(!logs.contains("Holiday"), "{logs}");
    assert!(logs.contains("skipped=2"), "the count is logged: {logs}");
}
