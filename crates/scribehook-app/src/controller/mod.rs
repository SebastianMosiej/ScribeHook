//! The app controller (spec §6.1, §6.7, §6.8a): a pure state machine. It turns inputs
//! (hotkey, widget buttons, recorder events, answers to its own requests) into effects
//! that the runtime executes. No I/O, no clock, no threads: every test drives it directly.
//!
//! The hotkey flow: `Hotkey` → [`Effect::CheckFreeSpace`] → `FreeBytes` →
//! [`Effect::ListDevices`] → `DevicesListed` → (`Prepare` → `Prepared` →)
//! [`Effect::CreateJob`] (the runtime creates the job and sends `Start`) → `Live` → … →
//! an ending → [`Effect::CompleteJob`] → "Saved" for 1.5 s → hidden.

mod state;

pub use state::RecPhase;

use scribehook_core::audio::recorder::{RecorderCommand, RecorderEvent};
use scribehook_core::audio::{AudioError, DeviceInfo, Selection, select_device};
use scribehook_core::disk::{DiskStatus, block_threshold, evaluate};
use scribehook_core::settings::{MainTab, MicGroup, Settings};
use scribehook_core::validate::{Problem, has_errors};
use std::time::{Duration, Instant};

/// How long "Saved – processing" stays on the widget (§6.7).
pub const SAVED_SHOWN: Duration = Duration::from_millis(1500);
/// After `Quit` during a recording, exit at the latest this long after (the `Recording`
/// job is then recovered by `Worker::resume` at the next start).
pub const QUIT_GUARD: Duration = Duration::from_secs(5);

/// Something that happened.
#[derive(Debug, Clone)]
pub enum Input {
    Hotkey,
    /// The widget's "Stop & send".
    WidgetStop,
    /// The widget's "Discard".
    WidgetDiscard,
    /// The tray's "Quit" (or closing the window when it quits).
    Quit,
    Recorder(RecorderEvent),
    /// The device set changed (debounced by the runtime). Also sent once at startup, so
    /// the preferred device is prepared before the first hotkey.
    DeviceChanged,
    /// Answer to [`Effect::ListDevices`].
    DevicesListed(Vec<DeviceInfo>),
    /// Answer to [`Effect::CheckFreeSpace`]: free bytes on the work folder's volume.
    FreeBytes(u64),
    /// Saved settings changed, with their validation result.
    SettingsApplied(Box<Settings>, Vec<Problem>),
    /// The missing-microphone window was closed.
    MissingMicClosed,
    /// Time passed (the runtime ticks while a deadline is pending, at least every 250 ms).
    Tick,
}

/// A user-facing event; the UI translates it (i18n).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// The hotkey was pressed but settings have errors; the status tab is opened.
    ConfigIncomplete,
    /// Free space is below the warning threshold; the recording still starts.
    DiskLow,
    /// The microphone disappeared; what was recorded is kept and queued.
    MicLost,
    /// The recording limit was reached; the recording was stopped and queued.
    LimitReached,
    /// Free space fell below the block threshold; the recording was stopped and queued.
    DiskFull,
    /// The recording ended on an error; what was recorded is kept and queued.
    RecordingInterrupted(AudioError),
    /// The recording could not start; nothing was kept.
    RecordingFailed(AudioError),
}

/// Something the runtime must do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Show the widget without activating it (never a focus-taking show).
    ShowWidget,
    HideWidget,
    RepaintWidget,
    Recorder(RecorderCommand),
    /// Create the job (`JobStore::create`), then send `Start` into its WAV path.
    CreateJob {
        device_name: String,
    },
    /// Apply the ending to the current job (`complete_recording`) and enqueue the result.
    CompleteJob(RecorderEvent),
    /// Remove the current job's directory (discard or a failed start; the recorder emits
    /// no event on `Discard`).
    RemoveJob,
    ShowMissingMic {
        connected: Vec<(DeviceInfo, MicGroup)>,
    },
    /// Bring the open missing-microphone window to the front (never a second one).
    FocusMissingMic,
    /// Show the "not enough free space" window.
    ShowDiskBlocked,
    OpenSettings {
        tab: MainTab,
    },
    Notify(Notice),
    /// List the capture devices; answer with [`Input::DevicesListed`].
    ListDevices,
    /// Probe the work folder's volume; answer with [`Input::FreeBytes`].
    CheckFreeSpace,
    /// Leave the process (after the runtime's own cleanup).
    Exit,
}

/// The state machine. See the module docs for the flow.
#[derive(Debug)]
pub struct Controller {
    phase: RecPhase,
    settings: Settings,
    problems: Vec<Problem>,
    /// The device the recorder has prepared successfully.
    prepared: Option<String>,
    /// A `Prepare` sent and not answered yet.
    pending_prepare: Option<String>,
    widget_visible: bool,
    missing_mic_open: bool,
    /// A device change during a recording, handled when the controller is idle again.
    device_change_pending: bool,
    /// When a quit waits for the recording's ending, the latest moment to exit anyway.
    quit_deadline: Option<Instant>,
    exited: bool,
}

impl Controller {
    pub fn new(settings: Settings, problems: Vec<Problem>) -> Self {
        Self {
            phase: RecPhase::Idle,
            settings,
            problems,
            prepared: None,
            pending_prepare: None,
            widget_visible: false,
            missing_mic_open: false,
            device_change_pending: false,
            quit_deadline: None,
            exited: false,
        }
    }

    pub fn phase(&self) -> &RecPhase {
        &self.phase
    }

    /// The earliest moment a [`Input::Tick`] changes something, for the runtime's wait.
    pub fn next_deadline(&self) -> Option<Instant> {
        let saved = match self.phase {
            RecPhase::Saved { until } => Some(until),
            _ => None,
        };
        match (saved, self.quit_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Handles one input at `now` and returns the effects in the order to execute them.
    pub fn handle(&mut self, now: Instant, input: Input) -> Vec<Effect> {
        let mut out = Vec::new();
        if self.exited {
            return out;
        }
        match input {
            Input::Hotkey => self.on_hotkey(&mut out),
            Input::WidgetStop => {
                if !matches!(self.phase, RecPhase::Idle | RecPhase::Saved { .. }) {
                    self.request_stop(&mut out);
                }
            }
            Input::WidgetDiscard => self.on_discard(&mut out),
            Input::Quit => self.on_quit(now, &mut out),
            Input::Recorder(ev) => self.on_recorder(now, ev, &mut out),
            Input::DeviceChanged => {
                if self.phase == RecPhase::Idle {
                    out.push(Effect::ListDevices);
                } else {
                    self.device_change_pending = true;
                }
            }
            Input::DevicesListed(devices) => self.on_devices(&devices, &mut out),
            Input::FreeBytes(free) => self.on_free_bytes(free, &mut out),
            Input::SettingsApplied(settings, problems) => {
                self.settings = *settings;
                self.problems = problems;
                if self.phase == RecPhase::Idle {
                    // The preferred microphone may have changed.
                    out.push(Effect::ListDevices);
                }
            }
            Input::MissingMicClosed => self.missing_mic_open = false,
            Input::Tick => self.on_tick(now, &mut out),
        }
        out
    }

    fn on_hotkey(&mut self, out: &mut Vec<Effect>) {
        if self.missing_mic_open {
            out.push(Effect::FocusMissingMic);
            return;
        }
        match self.phase {
            RecPhase::Idle | RecPhase::Saved { .. } => {
                if has_errors(&self.problems) {
                    out.push(Effect::OpenSettings {
                        tab: MainTab::Status,
                    });
                    out.push(Effect::Notify(Notice::ConfigIncomplete));
                    return;
                }
                self.phase = RecPhase::Checking {
                    stop_requested: false,
                };
                out.push(Effect::CheckFreeSpace);
            }
            _ => self.request_stop(out),
        }
    }

    /// A stop while recording: at once when live, otherwise remembered until it is.
    fn request_stop(&mut self, out: &mut Vec<Effect>) {
        if let Some(stop) = self.phase.stop_requested_mut() {
            *stop = true;
        } else if matches!(self.phase, RecPhase::Live { .. }) {
            out.push(Effect::Recorder(RecorderCommand::Stop));
            self.phase = RecPhase::Finishing;
        }
    }

    fn on_free_bytes(&mut self, free: u64, out: &mut Vec<Effect>) {
        if !matches!(self.phase, RecPhase::Checking { .. }) {
            return;
        }
        let s = &self.settings;
        let block = block_threshold(&s.disk.block, s.quality, s.max_recording_min);
        match evaluate(free, s.disk.warn_bytes, block) {
            DiskStatus::Block => {
                out.push(Effect::ShowDiskBlocked);
                self.go_idle(out);
            }
            DiskStatus::Warn => {
                out.push(Effect::Notify(Notice::DiskLow));
                out.push(Effect::ListDevices);
            }
            DiskStatus::Ok => out.push(Effect::ListDevices),
        }
    }

    fn on_devices(&mut self, devices: &[DeviceInfo], out: &mut Vec<Effect>) {
        let selection = select_device(&self.settings.microphones, devices);
        match (&self.phase, selection) {
            (RecPhase::Checking { .. }, Selection::NoPreferred { connected }) => {
                out.push(Effect::ShowMissingMic { connected });
                self.missing_mic_open = true;
                self.go_idle(out);
            }
            (&RecPhase::Checking { stop_requested }, Selection::Use(d)) => {
                if !self.widget_visible {
                    out.push(Effect::ShowWidget);
                    self.widget_visible = true;
                }
                if self.prepared.as_deref() == Some(&d.id) {
                    out.push(Effect::CreateJob {
                        device_name: d.name,
                    });
                    self.phase = RecPhase::Starting { stop_requested };
                } else {
                    self.prepare(d.id, out);
                    self.phase = RecPhase::Preparing { stop_requested };
                }
            }
            (RecPhase::Idle, Selection::Use(d)) if self.prepared.as_deref() != Some(&d.id) => {
                self.prepare(d.id, out);
            }
            _ => {}
        }
    }

    /// Sends `Prepare` unless the same one is already on its way.
    fn prepare(&mut self, device_id: String, out: &mut Vec<Effect>) {
        if self.pending_prepare.as_deref() == Some(&device_id) {
            return;
        }
        self.prepared = None;
        self.pending_prepare = Some(device_id.clone());
        out.push(Effect::Recorder(RecorderCommand::Prepare { device_id }));
    }

    fn on_recorder(&mut self, now: Instant, ev: RecorderEvent, out: &mut Vec<Effect>) {
        match ev {
            RecorderEvent::Prepared { device_name } => {
                if let Some(id) = self.pending_prepare.take() {
                    self.prepared = Some(id);
                }
                if let RecPhase::Preparing { stop_requested } = self.phase {
                    out.push(Effect::CreateJob { device_name });
                    self.phase = RecPhase::Starting { stop_requested };
                }
            }
            RecorderEvent::Live { device_name } => {
                if let RecPhase::Starting { stop_requested } = self.phase {
                    if stop_requested {
                        out.push(Effect::Recorder(RecorderCommand::Stop));
                        self.phase = RecPhase::Finishing;
                    } else {
                        self.phase = RecPhase::Live {
                            since: now,
                            device_name,
                        };
                        out.push(Effect::RepaintWidget);
                    }
                }
            }
            RecorderEvent::Error(e) => self.on_error(e, out),
            ending => self.on_ending(now, ending, out),
        }
    }

    fn recording(&self) -> bool {
        matches!(
            self.phase,
            RecPhase::Starting { .. } | RecPhase::Live { .. } | RecPhase::Finishing
        )
    }

    /// An ending that keeps audio (`Stopped`, `DeviceLost`, `LimitReached`, `DiskBlocked`,
    /// `Interrupted`). A zero duration is handled by `complete_recording` (it removes the
    /// job), so every ending completes the job.
    fn on_ending(&mut self, now: Instant, ev: RecorderEvent, out: &mut Vec<Effect>) {
        if !self.recording() {
            return;
        }
        let (notice, needs_prepare) = match &ev {
            RecorderEvent::DeviceLost { .. } => (Some(Notice::MicLost), true),
            RecorderEvent::LimitReached { .. } => (Some(Notice::LimitReached), false),
            RecorderEvent::DiskBlocked { .. } => (Some(Notice::DiskFull), false),
            RecorderEvent::Interrupted { error, .. } => {
                // A WAV write or finish failure leaves the device usable; a read failure
                // needs a new Prepare (recorder contract).
                let write = matches!(
                    error,
                    AudioError::Io {
                        op: "wav_write" | "wav_finish",
                        ..
                    }
                );
                (Some(Notice::RecordingInterrupted(error.clone())), !write)
            }
            _ => (None, false),
        };
        if needs_prepare {
            self.prepared = None;
        }
        out.push(Effect::CompleteJob(ev));
        if let Some(n) = notice {
            out.push(Effect::Notify(n));
        }
        if self.quit_deadline.is_some() {
            self.exit(out);
        } else {
            self.phase = RecPhase::Saved {
                until: now + SAVED_SHOWN,
            };
            out.push(Effect::RepaintWidget);
        }
    }

    fn on_error(&mut self, e: AudioError, out: &mut Vec<Effect>) {
        match self.phase {
            RecPhase::Preparing { .. } => {
                self.prepared = None;
                self.pending_prepare = None;
                out.push(Effect::Notify(Notice::RecordingFailed(e)));
                self.leave_or_exit(out);
            }
            _ if self.recording() => {
                // A failed Start leaves no WAV; the job directory goes. Prepare again next
                // time rather than trust the device.
                self.prepared = None;
                out.push(Effect::RemoveJob);
                out.push(Effect::Notify(Notice::RecordingFailed(e)));
                self.leave_or_exit(out);
            }
            _ => {
                // A background Prepare (device change) failed.
                if self.pending_prepare.take().is_some() {
                    self.prepared = None;
                }
            }
        }
    }

    fn on_discard(&mut self, out: &mut Vec<Effect>) {
        match self.phase {
            RecPhase::Starting { .. } | RecPhase::Live { .. } => {
                out.push(Effect::Recorder(RecorderCommand::Discard));
                out.push(Effect::RemoveJob);
                self.leave_or_exit(out);
            }
            RecPhase::Checking { .. } | RecPhase::Preparing { .. } => self.leave_or_exit(out),
            _ => {}
        }
    }

    fn on_quit(&mut self, now: Instant, out: &mut Vec<Effect>) {
        if self.quit_deadline.is_some() {
            return;
        }
        match self.phase {
            RecPhase::Live { .. } => {
                out.push(Effect::Recorder(RecorderCommand::Stop));
                self.phase = RecPhase::Finishing;
                self.quit_deadline = Some(now + QUIT_GUARD);
            }
            RecPhase::Starting { .. } => {
                self.request_stop(out);
                self.quit_deadline = Some(now + QUIT_GUARD);
            }
            RecPhase::Finishing => self.quit_deadline = Some(now + QUIT_GUARD),
            _ => self.exit(out),
        }
    }

    fn on_tick(&mut self, now: Instant, out: &mut Vec<Effect>) {
        if self.quit_deadline.is_some_and(|d| now >= d) {
            self.exit(out);
            return;
        }
        if let RecPhase::Saved { until } = self.phase
            && now >= until
        {
            self.go_idle(out);
        }
    }

    /// Back to `Idle`, or out of the process when a quit is waiting.
    fn leave_or_exit(&mut self, out: &mut Vec<Effect>) {
        if self.quit_deadline.is_some() {
            self.exit(out);
        } else {
            self.go_idle(out);
        }
    }

    fn go_idle(&mut self, out: &mut Vec<Effect>) {
        self.phase = RecPhase::Idle;
        if self.widget_visible {
            out.push(Effect::HideWidget);
            self.widget_visible = false;
        }
        if self.device_change_pending {
            self.device_change_pending = false;
            out.push(Effect::ListDevices);
        }
    }

    fn exit(&mut self, out: &mut Vec<Effect>) {
        self.phase = RecPhase::Idle;
        self.quit_deadline = None;
        self.exited = true;
        out.push(Effect::Exit);
    }
}
