//! Audio pipeline pieces: mono downmix, anti-aliased resampling and the crash-safe WAV writer.

pub mod dsp;
pub mod wav;

const fn assert_send<T: Send>() {}
const _: () = assert_send::<dsp::Resampler>();
const _: () = assert_send::<wav::WavSink>();
