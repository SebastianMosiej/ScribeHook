//! Free-space thresholds and the disk-space probe.

use crate::settings::{BlockMode, Quality};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::core::PCWSTR;

/// Minimum block threshold for [`BlockMode::FromLimit`].
pub const BLOCK_FLOOR_BYTES: u64 = 200_000_000;

/// Ordered from fine to worst, so the worst of several is their `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum DiskStatus {
    #[default]
    Ok,
    Warn,
    Block,
}

/// Free space below which recording is refused.
/// `FromLimit` = max(floor, two full-length recordings at `quality`).
pub fn block_threshold(mode: &BlockMode, q: Quality, max_recording_min: u32) -> u64 {
    match *mode {
        BlockMode::Fixed { bytes } => bytes,
        BlockMode::FromLimit => q
            .bytes_per_min()
            .saturating_mul(u64::from(max_recording_min))
            .saturating_mul(2)
            .max(BLOCK_FLOOR_BYTES),
    }
}

/// Block is checked first, so a misconfigured `block > warn` still blocks.
pub fn evaluate(free: u64, warn: u64, block: u64) -> DiskStatus {
    if free < block {
        DiskStatus::Block
    } else if free < warn {
        DiskStatus::Warn
    } else {
        DiskStatus::Ok
    }
}

/// Bytes available to the current user on the volume of `p`. If `p` does not
/// exist yet (or is a file), the nearest existing directory is used; relative
/// paths resolve against the current directory. The folder is asked about in its
/// `\\?\` form, so a work folder deeper than the old 260-character limit, which the
/// rest of the app reaches as well, still gets an answer rather than an error that
/// would turn the free-space guard off.
pub fn free_bytes(p: &Path) -> std::io::Result<u64> {
    let abs = std::path::absolute(p).unwrap_or_default();
    let mut dir = abs.as_path();
    while !dir.is_dir() {
        match dir.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => dir = parent,
            _ => {
                dir = Path::new(".");
                break;
            }
        }
    }
    // Canonical is `\\?\C:\...` (or `\\?\UNC\...`); with a trailing separator, as a
    // share's root needs it.
    let mut asked = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    asked.push("");
    let wide: Vec<u16> = asked.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut avail: u64 = 0;
    // SAFETY: `wide` is NUL-terminated and outlives the call; `avail` is a valid
    // out-pointer; the other out-parameters are optional and passed as None.
    unsafe {
        GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut avail), None, None)
            .map_err(std::io::Error::from)?;
    }
    Ok(avail)
}
