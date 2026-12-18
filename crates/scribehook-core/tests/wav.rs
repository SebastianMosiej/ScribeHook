use scribehook_core::audio::wav::{WAV_HEADER_LEN, WavSink, pcm_data_range, repair_wav};
use std::io::{Read, Seek, SeekFrom, Write};

fn tone(rate: u32, secs: f32) -> Vec<f32> {
    (0..(rate as f32 * secs) as usize)
        .map(|i| (i as f32 * 0.05).sin() * 0.5)
        .collect()
}

#[test]
fn wav_roundtrip_duration() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.wav");
    let mut s = WavSink::create(&p, 16_000).unwrap();
    for c in tone(16_000, 2.5).chunks(1600) {
        s.write(c).unwrap();
    }
    assert_eq!(s.finish().unwrap(), 2500);
    let r = hound::WavReader::open(&p).unwrap();
    assert_eq!(r.spec().channels, 1);
    assert_eq!(r.spec().bits_per_sample, 16);
    assert_eq!(r.duration(), 40_000);
}

#[test]
fn write_clamps_and_maps_nan() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.wav");
    let mut s = WavSink::create(&p, 16_000).unwrap();
    s.write(&[2.0, -2.0, f32::NAN, 0.5]).unwrap();
    s.finish().unwrap();
    let v: Vec<i16> = hound::WavReader::open(&p)
        .unwrap()
        .samples::<i16>()
        .map(|x| x.unwrap())
        .collect();
    assert_eq!(v, vec![32767, -32767, 0, 16384]);
}

#[test]
fn repair_wav_fixes_sizes_after_truncated_header() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.wav");
    let mut s = WavSink::create(&p, 16_000).unwrap();
    s.write(&tone(16_000, 1.2)).unwrap();
    s.finish().unwrap();
    let mut f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
    f.seek(SeekFrom::Start(4)).unwrap();
    f.write_all(&36u32.to_le_bytes()).unwrap();
    f.seek(SeekFrom::Start(40)).unwrap();
    f.write_all(&0u32.to_le_bytes()).unwrap();
    drop(f);
    let ms = repair_wav(&p).unwrap();
    assert!((ms as i64 - 1200).abs() <= 70, "ms {ms}");
    assert_eq!(hound::WavReader::open(&p).unwrap().duration(), 19_200);
}

#[test]
fn crash_keeps_audio_up_to_last_header_flush() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.wav");
    let mut s = WavSink::create(&p, 16_000).unwrap();
    for c in tone(16_000, 2.5).chunks(1600) {
        s.write(c).unwrap();
    }
    // hound's Drop finalizes the header, so a plain drop would not simulate a crash.
    // Leaking the handle skips every finalize; std opens files share-read on Windows,
    // so the leaked handle does not block the reads below.
    std::mem::forget(s);
    let r = hound::WavReader::open(&p).unwrap();
    assert!(r.duration() >= 32_000, "duration {}", r.duration());
    drop(r);
    // At most 8 KiB (~256 ms) is still buffered after the 2.0 s checkpoint, so repair
    // must recover bytes beyond the checkpointed header.
    assert!(repair_wav(&p).unwrap() >= 2200);
}

#[test]
fn repair_truncates_odd_trailing_byte() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.wav");
    let mut s = WavSink::create(&p, 16_000).unwrap();
    s.write(&tone(16_000, 0.5)).unwrap();
    s.finish().unwrap();
    let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    f.write_all(&[7]).unwrap();
    drop(f);
    assert_eq!(repair_wav(&p).unwrap(), 500);
    assert_eq!(std::fs::metadata(&p).unwrap().len(), 44 + 16_000);
}

#[test]
fn repair_rejects_bad_files() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.wav");
    std::fs::write(&p, b"not a wav file at all, definitely not").unwrap();
    assert_eq!(
        repair_wav(&p).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    // stereo is not repairable
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&p, spec).unwrap();
    w.write_sample(0i16).unwrap();
    w.write_sample(0i16).unwrap();
    w.finalize().unwrap();
    assert_eq!(
        repair_wav(&p).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    // RIFF/WAVE without fmt
    let mut b = b"RIFF".to_vec();
    b.extend(12u32.to_le_bytes());
    b.extend(b"WAVEdata");
    b.extend(0u32.to_le_bytes());
    std::fs::write(&p, &b).unwrap();
    assert_eq!(
        pcm_data_range(&p).unwrap().1,
        0,
        "data without fmt is fine for range"
    );
    assert_eq!(
        repair_wav(&p).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
}

fn chunk(id: &[u8; 4], body: &[u8], out: &mut Vec<u8>) {
    out.extend(id);
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    if body.len() % 2 == 1 {
        out.push(0);
    }
}

fn fmt_body() -> Vec<u8> {
    let mut f = Vec::new();
    f.extend(1u16.to_le_bytes());
    f.extend(1u16.to_le_bytes());
    f.extend(16_000u32.to_le_bytes());
    f.extend(32_000u32.to_le_bytes());
    f.extend(2u16.to_le_bytes());
    f.extend(16u16.to_le_bytes());
    f
}

fn wav_with(extra: &[(&[u8; 4], Vec<u8>)], data: &[u8]) -> Vec<u8> {
    let mut body = b"WAVE".to_vec();
    chunk(b"fmt ", &fmt_body(), &mut body);
    for (id, b) in extra {
        chunk(id, b, &mut body);
    }
    chunk(b"data", data, &mut body);
    let mut v = b"RIFF".to_vec();
    v.extend((body.len() as u32).to_le_bytes());
    v.extend(body);
    v
}

#[test]
fn pcm_data_range_finds_data_chunk() {
    let dir = tempfile::tempdir().unwrap();
    // plain hound file: offset 44
    let p = dir.path().join("a.wav");
    let mut s = WavSink::create(&p, 16_000).unwrap();
    s.write(&tone(16_000, 0.1)).unwrap();
    s.finish().unwrap();
    assert_eq!(pcm_data_range(&p).unwrap(), (44, 3200));

    // LIST chunk before data (even size)
    let data = [1u8, 0, 2, 0, 3, 0, 4, 0];
    let list = wav_with(&[(b"LIST", vec![9u8; 26])], &data);
    let p = dir.path().join("list.wav");
    std::fs::write(&p, &list).unwrap();
    let (off, len) = pcm_data_range(&p).unwrap();
    assert_eq!(len, 8);
    assert_eq!(off, 12 + 8 + 16 + 8 + 26 + 8);
    let mut f = std::fs::File::open(&p).unwrap();
    f.seek(SeekFrom::Start(off)).unwrap();
    let mut got = vec![0u8; len as usize];
    f.read_exact(&mut got).unwrap();
    assert_eq!(got, data);
}

#[test]
fn pcm_data_range_pads_odd_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("odd.wav");
    let data = [5u8, 0, 6, 0];
    std::fs::write(&p, wav_with(&[(b"junk", vec![1u8; 5])], &data)).unwrap();
    let (off, len) = pcm_data_range(&p).unwrap();
    assert_eq!(off, 12 + 8 + 16 + 8 + 6 + 8);
    assert_eq!(len, 4);
}

#[test]
fn pcm_data_range_clamps_to_file_and_rejects_non_riff() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("c.wav");
    let mut v = wav_with(&[], &[1, 0, 2, 0, 3, 0, 4, 0]);
    let hdr = v.len() - 8 - 4;
    v[hdr..hdr + 4].copy_from_slice(&[0xFF; 4]);
    std::fs::write(&p, &v).unwrap();
    // 0xFFFFFFFF means "to EOF"
    assert_eq!(pcm_data_range(&p).unwrap(), (44, 8));
    // a large but finite claim is clamped to the file
    v[hdr..hdr + 4].copy_from_slice(&1_000_000u32.to_le_bytes());
    std::fs::write(&p, &v).unwrap();
    assert_eq!(pcm_data_range(&p).unwrap(), (44, 8));
    std::fs::write(&p, b"RIFX....WAVE").unwrap();
    assert_eq!(
        pcm_data_range(&p).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
}

#[test]
fn crash_before_first_second_is_repairable() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.wav");
    let mut s = WavSink::create(&p, 16_000).unwrap();
    s.write(&tone(16_000, 0.3)).unwrap();
    std::mem::forget(s);
    hound::WavReader::open(&p).unwrap();
    repair_wav(&p).unwrap();

    let p2 = dir.path().join("b.wav");
    let s = WavSink::create(&p2, 16_000).unwrap();
    std::mem::forget(s);
    assert_eq!(repair_wav(&p2).unwrap(), 0);
}

#[test]
fn create_rejects_zero_rate_and_duration_accessor() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.wav");
    let e = WavSink::create(&p, 0).err().expect("must fail");
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    let mut s = WavSink::create(&p, 16_000).unwrap();
    assert_eq!(s.duration_ms(), 0);
    s.write(&tone(16_000, 0.5)).unwrap();
    assert_eq!(s.duration_ms(), 500);
    assert_eq!(s.finish().unwrap(), 500);
}

#[test]
fn pcm_data_range_size_zero_runs_to_eof() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("z.wav");
    let mut v = wav_with(&[], &[1u8; 3200]);
    let hdr = v.len() - 3200 - 4;
    v[hdr..hdr + 4].copy_from_slice(&0u32.to_le_bytes());
    std::fs::write(&p, &v).unwrap();
    assert_eq!(pcm_data_range(&p).unwrap(), (44, 3200));
    // odd trailing byte is not a whole sample
    v.push(9);
    std::fs::write(&p, &v).unwrap();
    assert_eq!(pcm_data_range(&p).unwrap(), (44, 3200));
}

#[test]
fn samples_counts_written_samples() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.wav");
    let mut s = WavSink::create(&p, 16_000).unwrap();
    assert_eq!(s.samples(), 0);
    s.write(&[0.1; 10]).unwrap();
    assert_eq!(s.samples(), 10);
    assert_eq!(
        s.duration_ms(),
        0,
        "10 samples floor to 0 ms but are not empty"
    );
}

#[test]
fn empty_sink_is_exactly_one_header_long() {
    let dir = tempfile::tempdir().unwrap();
    for rate in [16_000, 24_000, 48_000] {
        let p = dir.path().join(format!("{rate}.wav"));
        drop(WavSink::create(&p, rate).unwrap());
        assert_eq!(std::fs::metadata(&p).unwrap().len(), WAV_HEADER_LEN);
    }
}
