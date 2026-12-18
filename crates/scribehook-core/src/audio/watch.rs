//! Device change notifications (spec §6.1: the audio client is re-opened "on device
//! change"). Only ids travel; the receiver re-lists devices with
//! [`list_input_devices`](super::list_input_devices).

use super::AudioError;
use super::devices::{backend, backend_code};
use crossbeam_channel::Sender;
use std::sync::mpsc;
use std::thread::JoinHandle;
use windows::Win32::Foundation::E_FAIL;

/// A change in the set of audio endpoints. Render endpoints are reported too, because the
/// added/removed notifications do not carry a direction; receivers simply re-list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceChange {
    Added(String),
    Removed(String),
    /// The default capture device changed (any role).
    DefaultChanged,
    /// An endpoint was enabled, disabled, unplugged or plugged in.
    StateChanged(String),
}

/// Keeps an `IMMNotificationClient` registered on its own MTA thread. Dropping it
/// unregisters the callbacks and joins the thread.
pub struct DeviceWatcher {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl DeviceWatcher {
    /// Registers for endpoint notifications; each one is sent to `tx` (a closed receiver
    /// is ignored). The callbacks run on a Windows audio thread and only send.
    ///
    /// # Errors
    /// `Backend` when COM or the registration fails.
    pub fn start(tx: Sender<DeviceChange>) -> Result<Self, AudioError> {
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), AudioError>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("device-watcher".into())
            .spawn(move || watch(tx, &ready_tx, &stop_rx))
            .map_err(|_| backend_code("watch_thread", E_FAIL.0))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop: Some(stop_tx),
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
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

fn watch(
    tx: Sender<DeviceChange>,
    ready: &mpsc::Sender<Result<(), AudioError>>,
    stop: &mpsc::Receiver<()>,
) {
    let hr = wasapi::initialize_mta();
    if hr.is_err() {
        let _ = ready.send(Err(backend_code("com_init", hr.0)));
        return;
    }
    // Every COM object lives inside `register_and_wait` and is dropped before deinitialize.
    register_and_wait(tx, ready, stop);
    // SAFETY: balances the successful `initialize_mta` above on this same thread, after
    // the registration and the enumerator were released.
    unsafe { wasapi::deinitialize() };
}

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
            let _ = tx.send(DeviceChange::Added(id));
        });
    }
    {
        let tx = tx.clone();
        cb.set_device_removed_callback(move |id| {
            let _ = tx.send(DeviceChange::Removed(id));
        });
    }
    {
        let tx = tx.clone();
        cb.set_device_state_callback(move |id, _state| {
            let _ = tx.send(DeviceChange::StateChanged(id));
        });
    }
    cb.set_default_device_callback(move |dir, _role, _id| {
        if dir == wasapi::Direction::Capture {
            let _ = tx.send(DeviceChange::DefaultChanged);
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
