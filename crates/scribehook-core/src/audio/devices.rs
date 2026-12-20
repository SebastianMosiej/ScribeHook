//! Enumeration of active capture endpoints through WASAPI.

use super::AudioError;
use windows::Win32::Foundation::E_FAIL;

/// A capture endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Stable WASAPI endpoint id, the identity key. A name is matched only to recognise a
    /// known device back under a new id (`select::same_device_new_id`).
    pub id: String,
    /// Friendly name, for display only. Empty when Windows could not provide it.
    pub name: String,
}

pub(super) fn hresult(e: &wasapi::WasapiError) -> i32 {
    match e {
        wasapi::WasapiError::Windows(w) | wasapi::WasapiError::RegisterNotifications(w) => {
            w.code().0
        }
        _ => E_FAIL.0,
    }
}

pub(super) fn backend_code(op: &'static str, code: i32) -> AudioError {
    AudioError::Backend { op, code }
}

pub(super) fn backend(op: &'static str, e: &wasapi::WasapiError) -> AudioError {
    backend_code(op, hresult(e))
}

/// Lists active capture devices in the order Windows returns them.
///
/// Runs on a short-lived thread that owns its own MTA, so the caller's COM apartment
/// (the UI thread is STA) is never touched.
pub fn list_input_devices() -> Result<Vec<DeviceInfo>, AudioError> {
    std::thread::scope(|s| {
        s.spawn(enumerate).join().unwrap_or_else(|_| {
            tracing::warn!("device enumeration thread panicked");
            Err(backend_code("enumerate", E_FAIL.0))
        })
    })
}

/// Runs `f` inside a balanced MTA on the current thread. Every COM object `f` creates must
/// be dropped before it returns. `Err` is a `com_init` backend error.
pub(super) fn with_mta<R>(f: impl FnOnce() -> R) -> Result<R, AudioError> {
    let hr = wasapi::initialize_mta();
    if hr.is_err() {
        return Err(backend_code("com_init", hr.0));
    }
    let out = f();
    // SAFETY: balances the successful `initialize_mta` above (S_FALSE counts as success) on
    // this same thread, after `f` returned and released every COM object it created.
    unsafe { wasapi::deinitialize() };
    Ok(out)
}

fn enumerate() -> Result<Vec<DeviceInfo>, AudioError> {
    with_mta(list_active)?
}

fn list_active() -> Result<Vec<DeviceInfo>, AudioError> {
    let enumerator = wasapi::DeviceEnumerator::new().map_err(|e| backend("enumerate", &e))?;
    let collection = enumerator
        .get_device_collection(wasapi::Direction::Capture)
        .map_err(|e| backend("enumerate", &e))?;
    let mut out = Vec::new();
    for device in &collection {
        let device = device.map_err(|e| backend("enumerate", &e))?;
        let id = match device.get_id() {
            Ok(id) => id,
            Err(e) => {
                tracing::warn!(code = hresult(&e), "skipping capture device: id unreadable");
                continue;
            }
        };
        let name = device.get_friendlyname().unwrap_or_default();
        out.push(DeviceInfo { id, name });
    }
    Ok(out)
}
