//! Audio pipeline pieces: mono downmix, anti-aliased resampling, the crash-safe WAV writer
//! and microphone selection / device enumeration.

pub mod devices;
pub mod dsp;
pub mod select;
pub mod wav;

pub use devices::{DeviceInfo, list_input_devices};
pub use select::{Selection, merge_known, select_device};

/// Audio failure. `Display` strings are short codes; the UI translates them.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AudioError {
    /// The requested device is not among the active capture endpoints.
    #[error("device_not_found")]
    DeviceNotFound,
    /// A backend (WASAPI/COM) call failed; `code` is the HRESULT.
    #[error("backend:{op}:{code:#010x}")]
    Backend { op: &'static str, code: i32 },
}

const fn assert_send<T: Send>() {}
const _: () = assert_send::<dsp::Resampler>();
const _: () = assert_send::<wav::WavSink>();
