//! Audio pipeline pieces: mono downmix, anti-aliased resampling, the crash-safe WAV writer,
//! microphone selection / device enumeration, capture sources, the recorder thread, live
//! input levels and device change notifications.

pub mod capture;
pub mod devices;
pub mod dsp;
pub mod level;
pub mod recorder;
pub mod select;
pub mod watch;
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
    /// No audio arrived after a start and one re-open of the device (start watchdog).
    #[error("mic_not_responding")]
    MicNotResponding,
    /// `Start` arrived without a successful `Prepare`.
    #[error("not_prepared")]
    NotPrepared,
    /// A file or DSP step failed; `op` names the step (e.g. `wav_write`, `resampler`).
    #[error("io:{op}:{kind:?}")]
    Io {
        op: &'static str,
        kind: std::io::ErrorKind,
    },
    /// The recorder thread ended (it panicked): nothing can be recorded until a restart.
    /// A recording it was making has an unfinished WAV header and an unknown length.
    #[error("recorder_gone")]
    RecorderGone,
}

impl AudioError {
    /// A WAV write or finish failure (`Io { op: "wav_write" | "wav_finish" }`): the audio on
    /// disk may need a header repair, and the capture device itself is still usable.
    pub fn is_wav_write_failure(&self) -> bool {
        matches!(
            self,
            AudioError::Io {
                op: "wav_write" | "wav_finish",
                ..
            }
        )
    }
}

const fn assert_send<T: Send>() {}
const _: () = assert_send::<dsp::Resampler>();
const _: () = assert_send::<wav::WavSink>();
const _: () = assert_send::<capture::WasapiSource>();
const _: () = assert_send::<recorder::RecorderHandle>();
const _: () = assert_send::<level::LevelMonitor>();
const _: () = assert_send::<watch::DeviceWatcher>();
