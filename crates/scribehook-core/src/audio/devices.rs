//! Enumeration of active capture endpoints through WASAPI.

use super::AudioError;

/// A capture endpoint: stable WASAPI endpoint id plus its friendly name (may be empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
}

const E_FAIL: i32 = 0x8000_4005_u32 as i32;

fn hresult(e: &wasapi::WasapiError) -> i32 {
    match e {
        wasapi::WasapiError::Windows(w) => w.code().0,
        _ => E_FAIL,
    }
}

fn backend(op: &'static str, e: &wasapi::WasapiError) -> AudioError {
    AudioError::Backend {
        op,
        code: hresult(e),
    }
}

/// Lists active capture devices in the order Windows returns them.
///
/// Runs on a short-lived thread that owns its own MTA, so the caller's COM apartment
/// (the UI thread is STA) is never touched.
pub fn list_input_devices() -> Result<Vec<DeviceInfo>, AudioError> {
    std::thread::scope(|s| {
        s.spawn(enumerate)
            .join()
            .unwrap_or(Err(AudioError::Backend {
                op: "enumerate",
                code: E_FAIL,
            }))
    })
}

fn enumerate() -> Result<Vec<DeviceInfo>, AudioError> {
    let hr = wasapi::initialize_mta();
    if hr.is_err() {
        return Err(AudioError::Backend {
            op: "com_init",
            code: hr.0,
        });
    }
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
