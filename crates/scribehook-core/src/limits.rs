//! The ranges of the numeric settings, all of them here: the settings window builds its
//! fields from them, and the core holds a hand-edited `settings.json` (or the dev CLI) to
//! them where a value out of range would do harm.

use std::ops::RangeInclusive;

/// The recording limit, in minutes. A WAV file stops at 4 GiB, and the longest limit
/// stays well under it even at the highest quality (one fixed maximum for every quality
/// is enough; `the_longest_recording_fits_a_wav_file_at_every_quality` checks it).
pub const RECORDING_MINUTES: RangeInclusive<u32> = 1..=240;

/// The largest free-space threshold (warn or block), in bytes (1 TB).
pub const THRESHOLD_BYTES_MAX: u64 = 1_000_000_000_000;

/// How long the archive keeps a note, in days (0: no age limit; at most ten years).
pub const ARCHIVE_DAYS: RangeInclusive<u32> = 0..=3_650;

/// How many notes the archive keeps (0: no count limit).
pub const ARCHIVE_ENTRIES: RangeInclusive<u32> = 0..=100_000;

/// How long a stage is retried, in hours: from an hour to a week.
pub const GIVE_UP_HOURS: RangeInclusive<u32> = 1..=168;

/// How long a delivery waits for the webhook's answer, in seconds: a workflow that
/// answers only when it finishes (n8n "when last node finishes", a Make webhook response
/// after an LLM step) can need minutes. At least 20 s, longer
/// than the 15 s connect timeout: a shorter wait could run out while still connecting,
/// and that is told apart from a note that was sent only by the connect timeout firing
/// first.
pub const TIMEOUT_SECS: RangeInclusive<u64> = 20..=600;

/// After how many days a failed note is recalled.
pub const REMINDER_DAYS: RangeInclusive<u32> = 1..=365;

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
