use chrono::{Duration as CDuration, TimeZone, Utc};
use scribehook_core::errors::{ErrorClass, classify_http};
use scribehook_core::retry::{is_exhausted, next_delay};

const DAY: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
use std::time::Duration;

#[test]
fn http_table() {
    for s in [401, 403, 404, 301, 302, 308] {
        assert_eq!(classify_http(s), ErrorClass::Config, "{s}");
    }
    for s in [408, 429, 500, 502, 503, 599] {
        assert_eq!(classify_http(s), ErrorClass::Retryable, "{s}");
    }
    for s in [400, 413, 415, 422, 499, 100, 200, 600] {
        assert_eq!(classify_http(s), ErrorClass::Content, "{s}");
    }
}

#[test]
fn backoff_sequence() {
    let got: Vec<u64> = (1..=7).map(|a| next_delay(a).as_secs()).collect();
    assert_eq!(got, [10, 30, 120, 600, 1800, 3600, 3600]);
    assert_eq!(next_delay(0), Duration::from_secs(10));
    assert_eq!(next_delay(u32::MAX), Duration::from_secs(3600));
}

#[test]
fn exhausted_after_24h_wall_clock() {
    let t0 = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    assert!(!is_exhausted(
        t0,
        t0 + CDuration::minutes(23 * 60 + 59),
        DAY
    ));
    assert!(is_exhausted(t0, t0 + CDuration::hours(24), DAY));
}

#[test]
fn clock_going_backwards_is_not_exhausted() {
    let t0 = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    assert!(!is_exhausted(t0, t0 - CDuration::hours(48), DAY));
}
