//! Helpers shared by integration tests.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// Writes `samples` as a mono 16-bit WAV named `audio.wav` in `dir`.
pub fn write_wav(dir: &Path, rate: u32, samples: &[i16]) -> PathBuf {
    let p = dir.join("audio.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&p, spec).unwrap();
    for s in samples {
        w.write_sample(*s).unwrap();
    }
    w.finalize().unwrap();
    p
}
