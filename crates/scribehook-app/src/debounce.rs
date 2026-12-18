//! A quiet-period timer: fires once after a burst of changes has stopped (window
//! placement saves, device change notifications, live settings validation).

use std::time::{Duration, Instant};

/// How long window placement changes must be quiet before they are saved (§6.7, ~500 ms);
/// device change notifications use the same delay.
pub const SAVE_DELAY: Duration = Duration::from_millis(500);

/// Fires once after [`touch`](Self::touch) calls have been quiet for the delay.
#[derive(Debug, Clone)]
pub struct Debouncer {
    delay: Duration,
    last: Option<Instant>,
}

impl Debouncer {
    /// A debouncer that fires `delay` after the last touch.
    pub fn new(delay: Duration) -> Self {
        Self { delay, last: None }
    }

    /// Records a change.
    pub fn touch(&mut self, now: Instant) {
        self.last = Some(now);
    }

    /// When it will fire, if a change is pending (for a `recv_timeout` loop).
    pub fn deadline(&self) -> Option<Instant> {
        self.last.map(|t| t + self.delay)
    }

    /// True once when `delay` has passed since the last touch; then false until the next
    /// touch.
    pub fn due(&mut self, now: Instant) -> bool {
        match self.deadline() {
            Some(d) if now >= d => {
                self.last = None;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debouncer_fires_once_after_quiet_period() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(SAVE_DELAY);
        assert!(!d.due(t0), "nothing touched yet");
        assert_eq!(d.deadline(), None);
        d.touch(t0);
        d.touch(t0 + Duration::from_millis(300));
        assert_eq!(d.deadline(), Some(t0 + Duration::from_millis(800)));
        assert!(
            !d.due(t0 + Duration::from_millis(700)),
            "300 + 500 not reached"
        );
        assert!(d.due(t0 + Duration::from_millis(800)));
        assert!(!d.due(t0 + Duration::from_millis(900)), "fires once");
        assert_eq!(d.deadline(), None);
    }
}
