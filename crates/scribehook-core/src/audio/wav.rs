//! Crash-safe 16-bit mono WAV writing, repair and `data` chunk location.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

const CHANNELS: u16 = 1;
const BITS: u16 = 16;
const BYTES_PER_SAMPLE: u64 = 2;
const I16_SCALE: f32 = 32767.0;
const WAVE_PCM: u16 = 1;
/// Length of the canonical PCM WAV header that [`WavSink`] writes. A shorter file holds no
/// audio at all.
pub const WAV_HEADER_LEN: u64 = 44;

fn duration_ms(samples: u64, rate: u32) -> u64 {
    samples * 1000 / u64::from(rate)
}

/// Checkpoints between two forced writes of the data to the disk (about 5 s of audio).
const CHECKPOINTS_PER_SYNC: u32 = 5;

/// Incremental 16-bit mono WAV writer.
///
/// Crash safety: a valid header is on disk from `create`; `write` checkpoints the header
/// (and flushes buffered data to Windows) once at least `sample_rate` samples have
/// accumulated since the last checkpoint, not on every call, so an app crash loses at
/// most about 1 s. Every [`CHECKPOINTS_PER_SYNC`]th checkpoint also forces the data out
/// of Windows' write cache, so a power loss loses at most about 5 s. Drop finalizes the
/// file. After a crash, `repair_wav` recovers audio even past the last checkpoint.
pub struct WavSink {
    writer: hound::WavWriter<io::BufWriter<File>>,
    /// A second handle to the file, to force its data to the disk.
    file: File,
    sample_rate: u32,
    samples: u64,
    since_flush: u32,
    since_sync: u32,
    syncs: u32,
}

fn to_io(e: hound::Error) -> io::Error {
    match e {
        hound::Error::IoError(e) => e,
        other => io::Error::other(other),
    }
}

impl WavSink {
    /// Create (truncating any existing file) and write the header to disk immediately.
    ///
    /// # Errors
    /// `InvalidInput` for a zero sample rate, otherwise I/O errors.
    pub fn create(path: &Path, sample_rate: u32) -> io::Result<Self> {
        if sample_rate == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sample rate must be > 0",
            ));
        }
        let spec = hound::WavSpec {
            channels: CHANNELS,
            sample_rate,
            bits_per_sample: BITS,
            sample_format: hound::SampleFormat::Int,
        };
        let file = File::create(path)?;
        let handle = file.try_clone()?;
        let mut writer = hound::WavWriter::new(io::BufWriter::new(file), spec).map_err(to_io)?;
        writer.flush().map_err(to_io)?;
        Ok(Self {
            writer,
            file: handle,
            sample_rate,
            samples: 0,
            since_flush: 0,
            since_sync: 0,
            syncs: 0,
        })
    }

    /// Clamp to [-1, 1] (NaN becomes 0) and write as 16-bit PCM.
    pub fn write(&mut self, mono: &[f32]) -> io::Result<()> {
        for &x in mono {
            let v = if x.is_nan() { 0.0 } else { x.clamp(-1.0, 1.0) };
            self.writer
                .write_sample((v * I16_SCALE).round() as i16)
                .map_err(to_io)?;
            self.samples += 1;
            self.since_flush += 1;
            if self.since_flush >= self.sample_rate {
                self.checkpoint()?;
            }
        }
        Ok(())
    }

    /// Writes the header and the buffered data to Windows, and every
    /// [`CHECKPOINTS_PER_SYNC`]th time on to the disk.
    fn checkpoint(&mut self) -> io::Result<()> {
        self.writer.flush().map_err(to_io)?;
        self.since_flush = 0;
        self.since_sync += 1;
        if self.since_sync >= CHECKPOINTS_PER_SYNC {
            self.file.sync_data()?;
            self.since_sync = 0;
            self.syncs += 1;
        }
        Ok(())
    }

    /// Number of samples written so far.
    pub fn samples(&self) -> u64 {
        self.samples
    }

    /// Duration of the samples written so far, in ms (rounded down).
    pub fn duration_ms(&self) -> u64 {
        duration_ms(self.samples, self.sample_rate)
    }

    /// Finalize the header, force the file to the disk and return the duration in ms
    /// (rounded down).
    pub fn finish(self) -> io::Result<u64> {
        let Self {
            writer,
            file,
            sample_rate,
            samples,
            ..
        } = self;
        writer.finalize().map_err(to_io)?;
        // The last seconds and the final header, which the periodic sync has not seen.
        file.sync_all()?;
        Ok(duration_ms(samples, sample_rate))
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

/// (offset, len) of the `data` chunk, parsed from the header. A claimed size of 0 or
/// 0xFFFFFFFF means "runs to EOF"; otherwise `len` is clamped to the actual file length.
/// `len` is rounded down to whole 16-bit samples.
///
/// # Errors
/// `InvalidData` if the file is not RIFF/WAVE or has no `data` chunk; other I/O errors.
pub fn pcm_data_range(path: &Path) -> io::Result<(u64, u64)> {
    let mut f = File::open(path)?;
    let l = walk(&mut f)?;
    let avail = l.file_len.saturating_sub(l.data_offset);
    let len = match l.data_size_claimed {
        0 | u32::MAX => avail,
        n => u64::from(n).min(avail),
    };
    Ok((l.data_offset, len & !(BYTES_PER_SAMPLE - 1)))
}

/// Rewrite the RIFF and `data` sizes from the file length (a crashed recording has a
/// stale header) and return the duration in ms.
///
/// Requires a `fmt ` chunk of PCM 16-bit mono. The data chunk runs to EOF whatever size
/// it claims; an odd trailing byte is truncated. Bytes after `data` are treated as audio,
/// so use this only on our own files.
///
/// # Errors
/// `InvalidData` if the file is not RIFF/WAVE, has no `fmt ` or `data` chunk, or is not
/// PCM 16-bit mono; other I/O errors.
pub fn repair_wav(path: &Path) -> io::Result<u64> {
    let mut f = OpenOptions::new().read(true).write(true).open(path)?;
    let l = walk(&mut f)?;
    let fmt = l.fmt.ok_or_else(|| invalid("no fmt chunk"))?;
    if fmt.tag != WAVE_PCM || fmt.channels != CHANNELS || fmt.bits != BITS || fmt.sample_rate == 0 {
        return Err(invalid("only PCM 16-bit mono WAV can be repaired"));
    }
    // A claimed size of 0 or 0xFFFFFFFF (or anything else) is replaced by "runs to EOF".
    let data_len = l.file_len.saturating_sub(l.data_offset) & !(BYTES_PER_SAMPLE - 1);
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
    Ok(duration_ms(data_len / BYTES_PER_SAMPLE, fmt.sample_rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_recording_is_forced_to_the_disk_every_few_seconds() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = WavSink::create(&dir.path().join("a.wav"), 16_000).unwrap();
        for _ in 0..12 {
            w.write(&[0.25; 16_000]).unwrap();
        }
        assert_eq!(w.syncs, 12 / CHECKPOINTS_PER_SYNC);
        assert_eq!(w.finish().unwrap(), 12_000);
    }
}
