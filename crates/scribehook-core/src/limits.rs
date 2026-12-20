//! The ranges of the numeric settings, in one place: the settings window builds its
//! fields from them, and the core holds a hand-edited `settings.json` (or the dev CLI) to
//! them when it uses a value or validates the settings.

use std::ops::RangeInclusive;

/// The recording limit, in minutes. A WAV file stops at 4 GiB, and the longest limit
/// stays well under it even at the highest quality (see the test below).
pub const RECORDING_MINUTES: RangeInclusive<u32> = 1..=240;

/// The largest free-space threshold (warn or block), in bytes (1 TB).
pub const THRESHOLD_BYTES_MAX: u64 = 1_000_000_000_000;

/// How long the archive keeps a note, in days (0: no age limit; at most ten years).
pub const ARCHIVE_DAYS: RangeInclusive<u32> = 0..=3_650;

/// How many notes the archive keeps (0: no count limit).
pub const ARCHIVE_ENTRIES: RangeInclusive<u32> = 0..=100_000;

/// How long a stage is retried, in hours.
pub const GIVE_UP_HOURS: RangeInclusive<u32> = crate::retry::GIVE_UP_HOURS_RANGE;

/// How long a delivery waits for the webhook's answer, in seconds.
pub const TIMEOUT_SECS: RangeInclusive<u64> = crate::destination::TIMEOUT_SECS_RANGE;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Quality;

    #[test]
    fn the_longest_recording_fits_a_wav_file_at_every_quality() {
        for q in [Quality::Khz16, Quality::Khz24, Quality::Khz48] {
            let bytes = q.bytes_per_min() * u64::from(*RECORDING_MINUTES.end());
            assert!(bytes < u64::from(u32::MAX) - 1024, "{q:?}: {bytes}");
        }
    }
}
