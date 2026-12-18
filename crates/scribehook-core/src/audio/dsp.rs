//! Mono downmix and streaming, anti-aliased sample-rate conversion.

use std::io;

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler as _};

/// Input chunk size handed to rubato. Larger chunks keep the FFT efficient while the
/// added latency (a few tens of ms) is irrelevant for note recording.
const CHUNK_FRAMES: usize = 1024;

/// Average of all channels per frame. A trailing partial frame is dropped.
///
/// `channels == 0` yields an empty Vec (never panics: this runs on the recorder thread).
pub fn downmix(interleaved: &[f32], channels: u16) -> Vec<f32> {
    if channels == 0 {
        return Vec::new();
    }
    let ch = usize::from(channels);
    if ch == 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks_exact(ch)
        .map(|frame| frame.iter().sum::<f32>() / ch as f32)
        .collect()
}

/// Streaming mono resampler (rubato FFT resampler, band-limited). Passthrough when the
/// rates are equal. Output is delay-compensated and its total length is
/// `round(total_in * out / in)` after `flush`.
///
/// `flush` is terminal: create a new `Resampler` per recording. Calling `process` after
/// `flush` is unspecified.
pub struct Resampler {
    inner: Option<Inner>,
}

struct Inner {
    fft: Fft<f32>,
    in_rate: u64,
    out_rate: u64,
    pending: Vec<f32>,
    out_buf: Vec<f32>,
    delay_left: usize,
    total_in: u64,
    total_out: u64,
}

impl Resampler {
    /// # Errors
    /// `InvalidInput` for a zero rate or if rubato rejects the rate pair.
    pub fn new(in_rate: u32, out_rate: u32) -> io::Result<Self> {
        if in_rate == 0 || out_rate == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sample rates must be > 0",
            ));
        }
        if in_rate == out_rate {
            return Ok(Self { inner: None });
        }
        let fft = Fft::<f32>::new(
            in_rate as usize,
            out_rate as usize,
            CHUNK_FRAMES,
            1,
            FixedSync::Input,
        )
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        let out_buf = vec![0.0; fft.output_frames_max()];
        let delay_left = fft.output_delay();
        Ok(Self {
            inner: Some(Inner {
                fft,
                in_rate: u64::from(in_rate),
                out_rate: u64::from(out_rate),
                pending: Vec::new(),
                out_buf,
                delay_left,
                total_in: 0,
                total_out: 0,
            }),
        })
    }

    /// Feed any number of samples (including 0); returns the output that is ready.
    pub fn process(&mut self, mono: &[f32]) -> Vec<f32> {
        let Some(inner) = self.inner.as_mut() else {
            return mono.to_vec();
        };
        inner.pending.extend_from_slice(mono);
        inner.total_in += mono.len() as u64;
        let mut out = Vec::new();
        while inner.pending.len() >= inner.fft.input_frames_next() {
            inner.run_chunk(&mut out);
        }
        out
    }

    /// Pad the remaining input with silence and drain the filter delay.
    pub fn flush(&mut self) -> Vec<f32> {
        let Some(inner) = self.inner.as_mut() else {
            return Vec::new();
        };
        let expected = (inner.total_in * inner.out_rate + inner.in_rate / 2) / inner.in_rate;
        let mut out = Vec::new();
        // Zero padding (rather than a partial chunk) yields the same tail and is simpler.
        while inner.total_out < expected {
            let need = inner.fft.input_frames_next();
            if inner.pending.len() < need {
                inner.pending.resize(need, 0.0);
            }
            inner.run_chunk(&mut out);
        }
        let over = usize::try_from(inner.total_out - expected).unwrap_or(0);
        out.truncate(out.len().saturating_sub(over));
        inner.total_out = expected;
        inner.pending.clear();
        out
    }
}

impl Inner {
    fn run_chunk(&mut self, out: &mut Vec<f32>) {
        let need = self.fft.input_frames_next();
        let out_frames = self.fft.output_frames_next();
        let input = InterleavedSlice::new(&self.pending[..need], 1, need).expect("input adapter");
        let mut output = InterleavedSlice::new_mut(&mut self.out_buf[..out_frames], 1, out_frames)
            .expect("output adapter");
        let (_, produced) = self
            .fft
            .process_into_buffer(&input, &mut output, None)
            .expect("resampler process");
        self.pending.drain(..need);
        let skip = self.delay_left.min(produced);
        self.delay_left -= skip;
        out.extend_from_slice(&self.out_buf[skip..produced]);
        self.total_out += (produced - skip) as u64;
    }
}
