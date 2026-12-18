//! Live input levels for the settings' microphone list (spec §6.1).
//!
//! The monitor runs only while the Microphones tab is visible: it opens its own
//! shared-mode clients (never the recorder's prepared one), and dropping it stops every
//! stream, so the microphone is idle again between recordings.

use super::capture::{CaptureSource, ReadOutcome, WasapiSource};
use super::devices::with_mta;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Lowest level reported, in dBFS; silence and empty input map here.
pub const FLOOR_DBFS: f32 = -96.0;
/// How long a peak is held before the shown level falls to the current one.
pub const PEAK_HOLD: Duration = Duration::from_millis(300);
/// With no packet for this long a device shows [FLOOR_DBFS] (a stalled driver).
const STALL: Duration = Duration::from_secs(1);

/// Peak level of `samples` in dBFS: `20·log10(max |s|)`, at least [`FLOOR_DBFS`].
/// Non-finite samples are ignored; never returns NaN or −∞.
pub fn peak_dbfs(samples: &[f32]) -> f32 {
    let peak = samples
        .iter()
        .filter(|s| s.is_finite())
        .fold(0.0f32, |m, s| m.max(s.abs()));
    if peak <= 0.0 {
        return FLOOR_DBFS;
    }
    (20.0 * peak.log10()).max(FLOOR_DBFS)
}

/// A held peak: rises at once, falls to the newest value after [`PEAK_HOLD`].
#[derive(Debug, Clone, Copy)]
struct Held {
    db: f32,
    at: Instant,
    last_data: Instant,
}

impl Held {
    fn update(&mut self, db: f32, now: Instant) {
        if db >= self.db || now.duration_since(self.at) >= PEAK_HOLD {
            self.db = db;
            self.at = now;
        }
    }
}

type Levels = Arc<Mutex<HashMap<String, Option<f32>>>>;

/// Captures from several devices at once and keeps their current peak levels.
pub struct LevelMonitor {
    levels: Levels,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LevelMonitor {
    /// Starts capturing from every device in `device_ids` on one background thread and
    /// returns at once; the devices are opened on that thread. The device list is fixed:
    /// start a new monitor when the devices change. A device that cannot be opened or
    /// started reports `None`; the others keep running. If the thread cannot start, every
    /// entry stays `None`.
    pub fn start(device_ids: Vec<String>) -> Self {
        let levels: Levels = Arc::new(Mutex::new(
            device_ids.iter().map(|id| (id.clone(), None)).collect(),
        ));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (levels, stop) = (levels.clone(), stop.clone());
            std::thread::Builder::new()
                .name("level-monitor".into())
                .spawn(move || {
                    if let Err(e) = with_mta(|| capture_loop(device_ids, &levels, &stop)) {
                        tracing::warn!(error = %e, "level monitor not started");
                    }
                })
                .map_err(|e| tracing::warn!(kind = ?e.kind(), "level monitor thread not started"))
                .ok()
        };
        Self {
            levels,
            stop,
            thread,
        }
    }

    /// The latest held peak per device id, in dBFS. `None` until the first audio arrives
    /// (the device is still opening) and after the device is lost or fails. A device that
    /// delivers no packet for a second falls to [`FLOOR_DBFS`]. Cheap: one map clone under a
    /// lock the capture thread holds only for single inserts.
    pub fn levels(&self) -> HashMap<String, Option<f32>> {
        self.levels.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

impl Drop for LevelMonitor {
    /// Stops every stream and joins the thread: at most one read wait (20 ms) or one
    /// device open.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn set(levels: &Levels, id: &str, v: Option<f32>) {
    if let Ok(mut l) = levels.lock() {
        l.insert(id.to_owned(), v);
    }
}

/// Runs inside the thread's MTA; every COM object is dropped before it returns.
fn capture_loop(device_ids: Vec<String>, levels: &Levels, stop: &AtomicBool) {
    let mut sources: Vec<(String, WasapiSource, Held)> = Vec::new();
    for id in device_ids {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let mut src = WasapiSource::new();
        match src.open(&id).and_then(|()| src.start()) {
            Ok(_) => {
                let now = Instant::now();
                let held = Held {
                    db: FLOOR_DBFS,
                    at: now,
                    last_data: now,
                };
                sources.push((id, src, held));
            }
            Err(e) => tracing::warn!(error = %e, "level monitor: device not opened"),
        }
    }
    let mut buf = Vec::new();
    while !sources.is_empty() {
        let mut i = 0;
        while i < sources.len() {
            if stop.load(Ordering::SeqCst) {
                for (_, src, _) in &mut sources {
                    src.stop();
                }
                return;
            }
            let (id, src, held) = &mut sources[i];
            buf.clear();
            match src.read(&mut buf) {
                Ok(ReadOutcome::Data) => {
                    let now = Instant::now();
                    held.last_data = now;
                    held.update(peak_dbfs(&buf), now);
                    set(levels, id, Some(held.db));
                    i += 1;
                }
                Ok(ReadOutcome::Empty) => {
                    // A device that stops delivering packets falls to the floor.
                    let now = Instant::now();
                    if now.duration_since(held.last_data) >= STALL {
                        held.update(FLOOR_DBFS, now);
                        set(levels, id, Some(held.db));
                    }
                    i += 1;
                }
                Ok(ReadOutcome::DeviceLost) | Err(_) => {
                    set(levels, id, None);
                    let (_, mut src, _) = sources.swap_remove(i);
                    src.stop();
                }
            }
        }
    }
}
