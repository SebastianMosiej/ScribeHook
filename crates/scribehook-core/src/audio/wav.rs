//! Crash-safe 16-bit mono WAV writing, repair and `data` chunk location.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Incremental 16-bit mono WAV writer. The header is checkpointed at least once per
/// second of audio, so a crash loses at most about 1 s.
pub struct WavSink {
    writer: hound::WavWriter<io::BufWriter<File>>,
    sample_rate: u32,
    samples: u64,
    since_flush: u32,
}

fn to_io(e: hound::Error) -> io::Error {
    match e {
        hound::Error::IoError(e) => e,
        other => io::Error::other(other),
    }
}

impl WavSink {
    pub fn create(path: &Path, sample_rate: u32) -> io::Result<Self> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let writer = hound::WavWriter::create(path, spec).map_err(to_io)?;
        Ok(Self {
            writer,
            sample_rate,
            samples: 0,
            since_flush: 0,
        })
    }

    /// Clamp to [-1, 1] (NaN becomes 0) and write as 16-bit PCM.
    pub fn write(&mut self, mono: &[f32]) -> io::Result<()> {
        for &x in mono {
            let v = if x.is_nan() { 0.0 } else { x.clamp(-1.0, 1.0) };
            self.writer
                .write_sample((v * 32767.0).round() as i16)
                .map_err(to_io)?;
            self.samples += 1;
            self.since_flush += 1;
            if self.since_flush >= self.sample_rate {
                self.writer.flush().map_err(to_io)?;
                self.since_flush = 0;
            }
        }
        Ok(())
    }

    /// Finalize the header and return the duration in ms (rounded down).
    pub fn finish(self) -> io::Result<u64> {
        let Self {
            writer,
            sample_rate,
            samples,
            ..
        } = self;
        writer.finalize().map_err(to_io)?;
        Ok(samples * 1000 / u64::from(sample_rate))
    }
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_owned())
}

struct Fmt {
    tag: u16,
    channels: u16,
    sample_rate: u32,
    bits: u16,
}

struct Layout {
    fmt: Option<Fmt>,
    data_offset: u64,
    /// Offset of the `data` chunk's size field.
    data_size_pos: u64,
    data_size_claimed: u32,
    file_len: u64,
}

/// The one chunk walker: validates RIFF/WAVE, then walks chunks (with pad bytes for odd
/// sizes) until `data`.
fn walk(f: &mut File) -> io::Result<Layout> {
    let file_len = f.metadata()?.len();
    let mut head = [0u8; 12];
    f.seek(SeekFrom::Start(0))?;
    f.read_exact(&mut head)
        .map_err(|_| invalid("file too short for a RIFF header"))?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return Err(invalid("not a RIFF/WAVE file"));
    }
    let mut pos = 12u64;
    let mut fmt = None;
    loop {
        if pos + 8 > file_len {
            return Err(invalid("no data chunk"));
        }
        let mut h = [0u8; 8];
        f.seek(SeekFrom::Start(pos))?;
        f.read_exact(&mut h)?;
        let size = u32::from_le_bytes([h[4], h[5], h[6], h[7]]);
        let body = pos + 8;
        match &h[0..4] {
            b"fmt " => {
                if size < 16 {
                    return Err(invalid("fmt chunk too short"));
                }
                let mut b = [0u8; 16];
                f.read_exact(&mut b)
                    .map_err(|_| invalid("truncated fmt chunk"))?;
                fmt = Some(Fmt {
                    tag: u16::from_le_bytes([b[0], b[1]]),
                    channels: u16::from_le_bytes([b[2], b[3]]),
                    sample_rate: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
                    bits: u16::from_le_bytes([b[14], b[15]]),
                });
            }
            b"data" => {
                return Ok(Layout {
                    fmt,
                    data_offset: body,
                    data_size_pos: pos + 4,
                    data_size_claimed: size,
                    file_len,
                });
            }
            _ => {}
        }
        pos = body + u64::from(size) + u64::from(size & 1);
    }
}

/// (offset, len) of the `data` chunk, parsed from the header. `len` is clamped to the
/// actual file length.
pub fn pcm_data_range(path: &Path) -> io::Result<(u64, u64)> {
    let mut f = File::open(path)?;
    let l = walk(&mut f)?;
    let avail = l.file_len.saturating_sub(l.data_offset);
    Ok((l.data_offset, u64::from(l.data_size_claimed).min(avail)))
}

/// Rewrite the RIFF and `data` sizes from the file length (a crashed recording has a
/// stale header). Only our own format (PCM 16-bit mono) is repairable. Returns the
/// duration in ms.
pub fn repair_wav(path: &Path) -> io::Result<u64> {
    let mut f = OpenOptions::new().read(true).write(true).open(path)?;
    let l = walk(&mut f)?;
    let fmt = l.fmt.ok_or_else(|| invalid("no fmt chunk"))?;
    if fmt.tag != 1 || fmt.channels != 1 || fmt.bits != 16 || fmt.sample_rate == 0 {
        return Err(invalid("only PCM 16-bit mono WAV can be repaired"));
    }
    // A claimed size of 0 or 0xFFFFFFFF (or anything else) is replaced by "runs to EOF".
    let data_len = l.file_len.saturating_sub(l.data_offset) & !1;
    let end = l.data_offset + data_len;
    if end != l.file_len {
        f.set_len(end)?;
    }
    let data_size = u32::try_from(data_len).map_err(|_| invalid("data chunk exceeds 4 GiB"))?;
    let riff_size = u32::try_from(end - 8).map_err(|_| invalid("file exceeds 4 GiB"))?;
    f.seek(SeekFrom::Start(4))?;
    f.write_all(&riff_size.to_le_bytes())?;
    f.seek(SeekFrom::Start(l.data_size_pos))?;
    f.write_all(&data_size.to_le_bytes())?;
    f.sync_all()?;
    Ok(data_len / 2 * 1000 / u64::from(fmt.sample_rate))
}

#[allow(dead_code)]
const fn assert_send<T: Send>() {}
const _: () = assert_send::<WavSink>();
