//! Device change notifications (spec §6.1: the audio client is re-opened "on device
//! change"). Only ids travel; the receiver re-lists devices with
//! [`list_input_devices`](super::list_input_devices).

use super::AudioError;
use super::devices::{backend, backend_code, with_mta};
use crossbeam_channel::Sender;
use std::sync::mpsc;
use std::thread::JoinHandle;
use windows::Win32::Foundation::E_FAIL;

/// A change in the set of audio endpoints. One plug or unplug produces several of these,
/// and render endpoints are reported too (the added/removed/state notifications carry no
/// direction): receivers debounce and simply re-list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceChange {
    /// An endpoint was added; carries its endpoint id.
    Added(String),
    /// An endpoint was removed; carries its endpoint id.
    Removed(String),
    /// The default capture device changed (any role). Render defaults are not reported.
    DefaultChanged,
    /// An endpoint was enabled, disabled, unplugged or plugged in; carries its endpoint id.
    StateChanged(String),
}

/// Keeps an `IMMNotificationClient` registered on its own MTA thread. Dropping it
/// unregisters the callbacks and joins the thread.
pub struct DeviceWatcher {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl DeviceWatcher {
    /// Registers for endpoint notifications and returns once the registration is in
    /// place; each notification is offered to `tx`. The callbacks run on a Windows audio
    /// thread and never block: when `tx` is full or its receiver is gone, the event is
    /// dropped (receivers re-list anyway). Pass an unbounded channel to keep every event.
    ///
    /// # Errors
    /// `Io` when the thread cannot start; `Backend` when COM or the registration fails.
    pub fn start(tx: Sender<DeviceChange>) -> Result<Self, AudioError> {
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), AudioError>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("device-watcher".into())
            .spawn(move || {
                let run = with_mta(|| register_and_wait(tx, &ready_tx, &stop_rx));
                if let Err(e) = run {
                    let _ = ready_tx.send(Err(e));
                }
            })
            .map_err(|e| AudioError::Io {
                op: "watch_thread",
                kind: e.kind(),
            })?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop: Some(stop_tx),
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            // The thread ended without reporting (it panicked).
            Err(_) => {
                let _ = thread.join();
                Err(backend_code("watch_thread", E_FAIL.0))
            }
        }
    }
}

impl Drop for DeviceWatcher {
    fn drop(&mut self) {
        // Dropping the sender wakes the thread.
        self.stop.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Runs inside the thread's MTA; the enumerator and the registration are dropped before
/// it returns.
fn register_and_wait(
    tx: Sender<DeviceChange>,
    ready: &mpsc::Sender<Result<(), AudioError>>,
    stop: &mpsc::Receiver<()>,
) {
    let enumerator = match wasapi::DeviceEnumerator::new() {
        Ok(e) => e,
        Err(e) => {
            let _ = ready.send(Err(backend("watch", &e)));
            return;
        }
    };
    let mut cb = wasapi::DeviceEventCallbacks::new();
    {
        let tx = tx.clone();
        cb.set_device_added_callback(move |id| {
            let _ = tx.try_send(DeviceChange::Added(id));
        });
    }
    {
        let tx = tx.clone();
        cb.set_device_removed_callback(move |id| {
            let _ = tx.try_send(DeviceChange::Removed(id));
        });
    }
    {
        let tx = tx.clone();
        cb.set_device_state_callback(move |id, _state| {
            let _ = tx.try_send(DeviceChange::StateChanged(id));
        });
    }
    cb.set_default_device_callback(move |dir, _role, _id| {
        if dir == wasapi::Direction::Capture {
            let _ = tx.try_send(DeviceChange::DefaultChanged);
        }
    });
    let registration = match enumerator.register_notification_callback(cb) {
        Ok(r) => r,
        Err(e) => {
            let _ = ready.send(Err(backend("watch", &e)));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    // Blocks until the watcher is dropped (the sender disconnects).
    let _ = stop.recv();
    drop(registration);
}
