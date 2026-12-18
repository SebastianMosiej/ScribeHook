//! Capture sources: the trait the recorder drives and the real WASAPI implementation.

use super::AudioError;
use super::devices::{backend, backend_code, hresult};
use std::collections::VecDeque;
use windows::Win32::Foundation::E_FAIL;

/// Native format of a started capture stream (samples are interleaved `f32`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureFormat {
    /// Native device rate in Hz; the recorder resamples from it.
    pub sample_rate: u32,
    /// Channels per interleaved frame; the recorder downmixes them to mono.
    pub channels: u16,
}

/// Result of one [`CaptureSource::read`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOutcome {
    /// Samples were appended to the output buffer.
    Data,
    /// Nothing arrived within the wait.
    Empty,
    /// The device disappeared; the stream cannot continue.
    DeviceLost,
}

/// A capture device driven by the recorder thread. Every method runs on that thread.
pub trait CaptureSource: Send {
    /// Release any previous client, look the device up by id and pre-initialise it.
    fn open(&mut self, device_id: &str) -> Result<(), AudioError>;
    /// Start the prepared stream.
    fn start(&mut self) -> Result<CaptureFormat, AudioError>;
    /// Wait briefly (about 20 ms at most) and append any captured samples to `out`.
    fn read(&mut self, out: &mut Vec<f32>) -> Result<ReadOutcome, AudioError>;
    /// Stop the stream and reset it so the prepared client can be started again.
    fn stop(&mut self);
    /// Friendly name of the opened device, for display only. Empty when unknown.
    fn device_name(&self) -> String {
        String::new()
    }
}

/// `AUDCLNT_E_DEVICE_INVALIDATED`: the endpoint was removed or disabled.
const AUDCLNT_E_DEVICE_INVALIDATED: i32 = 0x8889_0004_u32 as i32;
/// Longest wait for the capture event in one `read`.
const READ_WAIT_MS: u32 = 20;
/// Shared-mode buffer requested from the engine (100 ns units). Larger than the device
/// period so a slow disk write on the recorder thread cannot overflow it; event-driven
/// capture still signals once per period, so start latency is unchanged.
const BUFFER_HNS: i64 = 2_000_000;

#[derive(Debug, Clone, Copy)]
enum SampleKind {
    F32,
    I16,
    I24,
    I32,
}

impl SampleKind {
    fn bytes(self) -> usize {
        match self {
            SampleKind::I16 => 2,
            SampleKind::I24 => 3,
            SampleKind::F32 | SampleKind::I32 => 4,
        }
    }

    fn decode(self, b: &[u8]) -> f32 {
        match self {
            SampleKind::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            SampleKind::I16 => f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0,
            SampleKind::I24 => {
                (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0
            }
            SampleKind::I32 => {
                i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0
            }
        }
    }
}

struct Stream {
    client: wasapi::AudioClient,
    capture: wasapi::AudioCaptureClient,
    event: wasapi::Handle,
    kind: SampleKind,
    format: CaptureFormat,
    bytes: VecDeque<u8>,
}

/// Real WASAPI shared-mode, event-driven capture in the device mix format.
///
/// Lazy: `new` touches no COM; `open` (on the recorder thread, inside its MTA) looks the
/// device up by id and pre-initialises one client that is reused across recordings
/// (`stop` stops and resets it). `open` again re-creates it, e.g. after a device change.
#[derive(Default)]
pub struct WasapiSource {
    stream: Option<Stream>,
    name: String,
}

// SAFETY: `WasapiSource` holds COM interface pointers only after `open`, which runs on the
// recorder thread inside its MTA. The source is moved to that thread before `open` (while
// it holds no COM objects) and is used and dropped there, before the thread leaves COM.
// MTA objects may be used from any thread of the apartment, so no call ever crosses into
// another apartment.
unsafe impl Send for WasapiSource {}

impl WasapiSource {
    /// A source with no device. Hand it to the recorder unopened: `open` must run on the
    /// recorder thread (the `Send` impl relies on it holding no COM objects when moved).
    pub fn new() -> Self {
        Self::default()
    }
}

fn is_invalidated(e: &wasapi::WasapiError) -> bool {
    hresult(e) == AUDCLNT_E_DEVICE_INVALIDATED
}

fn sample_kind(fmt: &wasapi::WaveFormat) -> Result<SampleKind, AudioError> {
    let sub = fmt.get_subformat().map_err(|e| backend("mix_format", &e))?;
    let container = fmt.get_blockalign() / u32::from(fmt.get_nchannels().max(1));
    match (sub, container) {
        (wasapi::SampleType::Float, 4) => Ok(SampleKind::F32),
        (wasapi::SampleType::Int, 2) => Ok(SampleKind::I16),
        (wasapi::SampleType::Int, 3) => Ok(SampleKind::I24),
        (wasapi::SampleType::Int, 4) => Ok(SampleKind::I32),
        _ => Err(backend_code("mix_format", E_FAIL.0)),
    }
}

fn prepare(id: &str) -> Result<(Stream, String), AudioError> {
    let enumerator = wasapi::DeviceEnumerator::new().map_err(|e| backend("open", &e))?;
    let device = enumerator
        .get_device(id)
        .map_err(|_| AudioError::DeviceNotFound)?;
    let active = matches!(device.get_state(), Ok(wasapi::DeviceState::Active));
    if !active || device.get_direction() != wasapi::Direction::Capture {
        return Err(AudioError::DeviceNotFound);
    }
    let name = device.get_friendlyname().unwrap_or_default();
    let mut client = device
        .get_iaudioclient()
        .map_err(|e| backend("activate", &e))?;
    let fmt = client
        .get_mixformat()
        .map_err(|e| backend("mix_format", &e))?;
    let kind = sample_kind(&fmt)?;
    let (default_period, _) = client
        .get_device_period()
        .map_err(|e| backend("device_period", &e))?;
    client
        .initialize_client(
            &fmt,
            wasapi::Direction::Capture,
            wasapi::StreamMode::EventsShared {
                autoconvert: false,
                buffer_duration_hns: BUFFER_HNS.max(default_period),
            },
            None,
        )
        .map_err(|e| backend("initialize", &e))?;
    let event = client
        .set_get_eventhandle()
        .map_err(|e| backend("event_handle", &e))?;
    let capture = client
        .get_audiocaptureclient()
        .map_err(|e| backend("capture_client", &e))?;
    let format = CaptureFormat {
        sample_rate: fmt.get_samplespersec(),
        channels: fmt.get_nchannels(),
    };
    let stream = Stream {
        client,
        capture,
        event,
        kind,
        format,
        bytes: VecDeque::new(),
    };
    Ok((stream, name))
}

fn not_open(op: &'static str) -> AudioError {
    backend_code(op, E_FAIL.0)
}

impl CaptureSource for WasapiSource {
    fn open(&mut self, device_id: &str) -> Result<(), AudioError> {
        // Release the previous client before creating a new one.
        self.stream = None;
        self.name.clear();
        let (stream, name) = prepare(device_id)?;
        self.stream = Some(stream);
        self.name = name;
        Ok(())
    }

    fn start(&mut self) -> Result<CaptureFormat, AudioError> {
        let s = self.stream.as_mut().ok_or_else(|| not_open("start"))?;
        s.bytes.clear();
        s.client.start_stream().map_err(|e| backend("start", &e))?;
        Ok(s.format)
    }

    fn read(&mut self, out: &mut Vec<f32>) -> Result<ReadOutcome, AudioError> {
        let s = self.stream.as_mut().ok_or_else(|| not_open("read"))?;
        match s.event.wait_for_event(READ_WAIT_MS) {
            Ok(()) | Err(wasapi::WasapiError::EventTimeout) => {}
            Err(e) => return Err(backend("wait", &e)),
        }
        loop {
            match s.capture.get_next_packet_size() {
                Ok(Some(0) | None) => break,
                Ok(Some(_)) => {}
                Err(e) if is_invalidated(&e) => return Ok(ReadOutcome::DeviceLost),
                Err(e) => return Err(backend("read", &e)),
            }
            match s.capture.read_from_device_to_deque(&mut s.bytes) {
                Ok(_) => {}
                Err(e) if is_invalidated(&e) => return Ok(ReadOutcome::DeviceLost),
                Err(e) => return Err(backend("read", &e)),
            }
        }
        let size = s.kind.bytes();
        let whole = s.bytes.len() - s.bytes.len() % size;
        if whole == 0 {
            return Ok(ReadOutcome::Empty);
        }
        let bytes = s.bytes.make_contiguous();
        out.extend(bytes[..whole].chunks_exact(size).map(|b| s.kind.decode(b)));
        s.bytes.drain(..whole);
        Ok(ReadOutcome::Data)
    }

    fn stop(&mut self) {
        let Some(s) = self.stream.as_mut() else {
            return;
        };
        if let Err(e) = s.client.stop_stream() {
            tracing::warn!(code = hresult(&e), "capture stop failed");
        }
        if let Err(e) = s.client.reset_stream() {
            tracing::warn!(code = hresult(&e), "capture reset failed");
        }
        s.bytes.clear();
    }

    fn device_name(&self) -> String {
        self.name.clone()
    }
}
