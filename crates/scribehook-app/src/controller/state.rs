//! The recording phase the controller is in; the widget is drawn from it.

use std::time::Instant;

/// Where the hotkey flow stands. `stop_requested` remembers a stop (hotkey or widget
/// button) that came before the first audio: the recording then stops as soon as it is
/// live, so at least one packet is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecPhase {
    /// Nothing in progress; the widget is hidden.
    Idle,
    /// The hotkey was accepted: free space and devices are being checked. The widget is
    /// not shown yet for a new note (a refusal opens a window instead).
    Checking { stop_requested: bool },
    /// `device` is being opened; the widget shows "Starting…".
    Preparing {
        stop_requested: bool,
        device: String,
    },
    /// The job exists and `Start` was sent; waiting for the first audio.
    Starting { stop_requested: bool },
    /// Recording; the widget counts from `since` (the first audio).
    Live { since: Instant, device_name: String },
    /// `Stop` was sent; waiting for the recorder's ending.
    Finishing,
    /// "Saved – processing" is shown until `until`.
    Saved { until: Instant },
}

impl RecPhase {
    /// Before the first audio: the remembered stop.
    pub(super) fn stop_requested_mut(&mut self) -> Option<&mut bool> {
        match self {
            RecPhase::Checking { stop_requested }
            | RecPhase::Preparing { stop_requested, .. }
            | RecPhase::Starting { stop_requested } => Some(stop_requested),
            _ => None,
        }
    }

    /// No recording is being set up or made (a new one may start). `Checking` is not:
    /// the shortcut's checks may still start one (the UI's `RecPhaseView::is_quiet`,
    /// which shows them as idle, is not this).
    pub fn is_idle_or_saved(&self) -> bool {
        matches!(self, RecPhase::Idle | RecPhase::Saved { .. })
    }

    /// A job exists for the current recording: `Starting`, `Live` or `Finishing`.
    pub fn has_job(&self) -> bool {
        matches!(
            self,
            RecPhase::Starting { .. } | RecPhase::Live { .. } | RecPhase::Finishing
        )
    }
}
