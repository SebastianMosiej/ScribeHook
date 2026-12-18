use scribehook_core::audio::dsp::{Resampler, downmix};

fn sine(freq: f32, rate: u32, secs: f32) -> Vec<f32> {
    let n = (rate as f32 * secs) as usize;
    (0..n)
        .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.5)
        .collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn run(rs: &mut Resampler, input: &[f32], chunk: usize) -> Vec<f32> {
    let mut out = Vec::new();
    for c in input.chunks(chunk) {
        out.extend(rs.process(c));
    }
    out.extend(rs.flush());
    out
}

#[test]
fn downmix_stereo() {
    assert_eq!(downmix(&[1.0, 0.0, 0.5, 0.5, 0.2], 2), vec![0.5, 0.5]);
}

#[test]
fn downmix_mono_is_copy() {
    assert_eq!(downmix(&[0.1, 0.2, 0.3], 1), vec![0.1, 0.2, 0.3]);
}

#[test]
fn downmix_zero_channels_is_empty() {
    assert!(downmix(&[0.0, 1.0], 0).is_empty());
}

#[test]
fn resampler_zero_rate_is_invalid_input() {
    for (a, b) in [(0, 16_000), (48_000, 0)] {
        let e = Resampler::new(a, b).err().expect("must fail");
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    }
}

#[test]
fn resample_48k_to_16k_length() {
    let mut rs = Resampler::new(48_000, 16_000).unwrap();
    let out = run(&mut rs, &sine(440.0, 48_000, 1.0), 1024);
    assert!((out.len() as i64 - 16_000).abs() <= 32, "len {}", out.len());
}

#[test]
fn resample_suppresses_alias() {
    let input = sine(12_000.0, 48_000, 1.0);
    let mut rs = Resampler::new(48_000, 16_000).unwrap();
    let out = run(&mut rs, &input, 1024);
    let ratio = rms(&out[1000..out.len() - 1000]) / rms(&input);
    assert!(ratio < 0.01, "alias ratio {ratio}");
}

#[test]
fn resample_keeps_passband_and_alignment() {
    let input = sine(1000.0, 48_000, 1.0);
    let mut rs = Resampler::new(48_000, 16_000).unwrap();
    let out = run(&mut rs, &input, 777);
    let want = sine(1000.0, 16_000, 1.0);
    let n = 8000;
    let err: f32 = (2000..2000 + n)
        .map(|i| (out[i] - want[i]).abs())
        .fold(0.0, f32::max);
    assert!(err < 0.02, "max err {err} (delay not compensated?)");
}

#[test]
fn downmix_and_resample_44100_stereo_to_16k() {
    let mono = sine(440.0, 44_100, 1.0);
    let stereo: Vec<f32> = mono.iter().flat_map(|&s| [s, s]).collect();
    let mut rs = Resampler::new(44_100, 16_000).unwrap();
    let out = run(&mut rs, &downmix(&stereo, 2), 1000);
    assert!((out.len() as i64 - 16_000).abs() <= 32, "len {}", out.len());
}

#[test]
fn resample_chunked_equals_length() {
    let input = sine(300.0, 48_000, 1.0);
    let mut rs = Resampler::new(48_000, 16_000).unwrap();
    let mut out = Vec::new();
    let mut seed = 12345u32;
    let mut pos = 0;
    while pos < input.len() {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let n = 1 + (seed >> 8) as usize % 3000;
        let end = (pos + n).min(input.len());
        out.extend(rs.process(&input[pos..end]));
        pos = end;
    }
    out.extend(rs.process(&[]));
    out.extend(rs.flush());
    assert!((out.len() as i64 - 16_000).abs() <= 32, "len {}", out.len());
}

#[test]
fn passthrough_when_rates_equal() {
    let mut rs = Resampler::new(16_000, 16_000).unwrap();
    let x = vec![0.1, -0.2, 0.3];
    assert_eq!(rs.process(&x), x);
    assert!(rs.flush().is_empty());
}

#[test]
fn upsample_16k_to_48k_length() {
    let mut rs = Resampler::new(16_000, 48_000).unwrap();
    let out = run(&mut rs, &sine(440.0, 16_000, 1.0), 333);
    assert!((out.len() as i64 - 48_000).abs() <= 32, "len {}", out.len());
}
