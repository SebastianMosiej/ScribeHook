//! Retry schedule and give-up rule.

use chrono::{DateTime, Utc};
use std::ops::RangeInclusive;
use std::time::Duration;

pub const BACKOFF: [Duration; 5] = [
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(120),
    Duration::from_secs(600),
    Duration::from_secs(1800),
];
/// Delay for every attempt beyond `BACKOFF`.
pub const TAIL: Duration = Duration::from_secs(3600);
/// How long a stage is retried by default, in hours (`Settings::give_up_after_hours`).
pub const GIVE_UP_HOURS_DEFAULT: u32 = 24;
/// The give-up windows the settings may set: from an hour to a week away.
/// (Also in [`crate::limits`], with the other settings' ranges.)
pub const GIVE_UP_HOURS_RANGE: RangeInclusive<u32> = 1..=168;
/// Failures past the give-up window before a stage gives up. The window is wall-clock time,
/// which runs on while the PC sleeps, so the first attempts after a wake-up, often
/// before the network is back, must not end the job at once.
pub const GIVE_UP_LATE_FAILURES: u32 = 3;

/// Delay before retry number `attempt` (1-based; 0 behaves like 1).
pub fn next_delay(attempt: u32) -> Duration {
    let idx = attempt.saturating_sub(1) as usize;
    BACKOFF.get(idx).copied().unwrap_or(TAIL)
}

/// True once `give_up_after` of wall-clock time has passed since the stage's first
/// failure. A clock that went backwards is never exhausted.
pub fn is_exhausted(
    first_failure_at: DateTime<Utc>,
    now: DateTime<Utc>,
    give_up_after: Duration,
) -> bool {
    match (now - first_failure_at).to_std() {
        Ok(elapsed) => elapsed >= give_up_after,
        Err(_) => false,
    }
}
