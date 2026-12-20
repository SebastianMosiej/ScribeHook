//! The app controller (spec §6.1, §6.7, §6.8a): a pure state machine. It turns inputs
//! (hotkey, widget buttons, recorder events, answers to its own requests) into effects
//! that the runtime executes in order. No I/O, no clock, no threads: every test drives it
//! directly.
//!
//! The hotkey flow: `Hotkey` → [`Effect::CheckFreeSpace`] → `FreeBytes` →
//! [`Effect::ListDevices`] → `DevicesListed` → [`Effect::ShowWidget`] → `Prepare` →
//! `Prepared` (skipped when that device is already prepared) → [`Effect::CreateJob`] (the
//! runtime creates the job and sends `Start`) → `Live` → … → an ending →
//! [`Effect::CompleteJob`] → "Saved – processing" for [`SAVED_SHOWN`] → hidden. A refusal
//! (settings errors, no free space, no preferred microphone) opens a window instead and
//! returns to idle.

mod state;

pub use state::RecPhase;

use scribehook_core::audio::recorder::{RecorderCommand, RecorderEvent};
use scribehook_core::audio::{AudioError, DeviceInfo, Selection, select_device};
use scribehook_core::disk::{DiskStatus, block_threshold, evaluate};
use scribehook_core::settings::{MainTab, MicGroup, Settings};
use scribehook_core::validate::{Problem, has_errors};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How long "Saved – processing" stays on the widget (§6.7).
pub const SAVED_SHOWN: Duration = Duration::from_millis(1500);
/// After `Quit` during a recording, exit at the latest this long after (the `Recording`
/// job is then recovered by `Worker::resume` at the next start). Longer than a start that
/// never gets audio takes to give up (two watchdog waits), so such a start ends first.
pub const QUIT_GUARD: Duration = scribehook_core::audio::recorder::START_WATCHDOG
    .saturating_mul(2)
    .saturating_add(Duration::from_secs(2));

/// Something that happened.
#[derive(Debug, Clone)]
pub enum Input {
    /// The global hotkey was pressed.
    Hotkey,
    /// The widget's "Stop & send".
    WidgetStop,
    /// The widget's "Discard".
    WidgetDiscard,
    /// The tray's "Quit" (or closing the window when it quits).
    Quit,
    /// An event from the recorder thread.
    Recorder(RecorderEvent),
    /// The device set changed (debounced by the runtime). Also sent once at startup, so
    /// the preferred device is prepared before the first hotkey.
    DeviceChanged,
    /// Answer to [`Effect::ListDevices`].
    DevicesListed(Vec<DeviceInfo>),
    /// Answer to [`Effect::CheckFreeSpace`]: free bytes on the work folder's volume.
    /// Ignored unless a hotkey check is waiting for it (periodic checks go elsewhere).
    FreeBytes(u64),
    /// Saved settings changed, with their validation result.
    SettingsApplied(Box<Settings>, Vec<Problem>),
    /// The saved settings were checked again (a folder or a stored secret may have
    /// changed outside the app): the new result.
    Revalidated(Vec<Problem>),
    /// The missing-microphone window was closed (on every close path).
    MissingMicClosed,
    /// A transcription test started recording: the hotkey is refused and device changes
    /// wait until it ends.
    TestStarted,
    /// The test's recording ended; `reprepare`: the microphone must be prepared again
    /// (the recording failed or lost the device).
    TestEnded { reprepare: bool },
    /// The job queue started moving to a new working folder: the hotkey is refused until
    /// it ends, as a new job's folder is not known yet.
    MoveStarted,
    /// The queue move ended (moved or not).
    MoveEnded,
    /// Time passed: the runtime sends it when [`Controller::next_deadline`] is reached.
    Tick,
}

/// A user-facing event from the recording flow; the UI translates it (i18n).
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
    /// `n` failed jobs have waited longer than the reminder days (from the periodic
    /// check, at most once a day).
    FailedOverdue { n: usize },
    /// The hotkey was pressed while the job queue moves; nothing was recorded.
    QueueMoving,
    /// A recording could not be added to the queue yet (its completion keeps failing);
    /// it is kept on disk and queued at the latest by the next start.
    RecordingNotQueued,
}

/// Something the runtime must do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Show the widget without activating it (never a focus-taking show).
    ShowWidget,
    /// Hide the widget.
    HideWidget,
    /// Redraw the widget from the current phase.
    RepaintWidget,
    /// Send this command to the recorder.
    Recorder(RecorderCommand),
    /// Create the job (`JobStore::create`), then send `Start` into its WAV path with the
    /// quality, limit and block threshold from [`Controller::settings`].
    CreateJob { device_name: String },
    /// Apply the ending to the current job (`complete_recording`) and enqueue the result.
    CompleteJob(RecorderEvent),
    /// Remove the current job's directory (discard or a failed start; the recorder emits
    /// no event on `Discard`).
    RemoveJob,
    /// Open the missing-microphone window with the connected devices and their groups,
    /// offering `same_name` (a device with a preferred microphone's name) to the user.
    ShowMissingMic {
        connected: Vec<(DeviceInfo, MicGroup)>,
        same_name: Option<DeviceInfo>,
    },
    /// Bring the open missing-microphone window to the front (never a second one).
    FocusMissingMic,
    /// Close the missing-microphone window: a preferred microphone is connected now.
    CloseMissingMic,
    /// Show the "not enough free space" window with the free space and the block value.
    ShowDiskBlocked { free: u64, block: u64 },
    /// Open the main window on `tab`.
    OpenSettings { tab: MainTab },
    /// Tell the user (toast).
    Notify(Notice),
    /// List the capture devices; answer with [`Input::DevicesListed`].
    ListDevices,
    /// Probe the work folder's volume; answer with [`Input::FreeBytes`].
    CheckFreeSpace,
    /// Leave the process (after the runtime's own cleanup).
    Exit,
}

/// Why a transcription test cannot start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestRefusal {
    /// A recording, or another test, is in progress.
    Busy,
    /// No preferred microphone is prepared.
    NoMicrophone,
}

/// The state machine. See the module docs for the flow.
#[derive(Debug)]
pub struct Controller {
    phase: RecPhase,
    settings: Settings,
    problems: Vec<Problem>,
    /// The device the recorder has prepared, as far as the controller knows.
    prepared: Option<String>,
    /// Every `Prepare` sent and not answered yet, oldest first. The recorder answers
    /// them in order with `Prepared` or `Error`.
    in_flight: VecDeque<String>,
    widget_visible: bool,
    missing_mic_open: bool,
    /// A device change during a recording, handled when the controller is idle again.
    device_change_pending: bool,
    /// A transcription test is recording (the recorder is not free).
    testing: bool,
    /// The job queue is moving to a new working folder.
    moving: bool,
    /// When a quit waits for the recording's ending, the latest moment to exit anyway.
    quit_deadline: Option<Instant>,
    exited: bool,
}

impl Controller {
    /// Starts idle with the saved settings and their validation result.
    pub fn new(settings: Settings, problems: Vec<Problem>) -> Self {
        Self {
            phase: RecPhase::Idle,
            settings,
            problems,
            prepared: None,
            in_flight: VecDeque::new(),
            widget_visible: false,
            missing_mic_open: false,
            device_change_pending: false,
            testing: false,
            moving: false,
            quit_deadline: None,
            exited: false,
        }
    }

    /// Why a transcription test cannot start now, if it cannot.
    pub fn test_refusal(&self) -> Option<TestRefusal> {
        // "Saved" is only the widget's last look: the recorder is free.
        if !self.phase.is_idle_or_saved() || self.testing || self.moving {
            Some(TestRefusal::Busy)
        } else if self.prepared.is_none() || !self.in_flight.is_empty() {
            Some(TestRefusal::NoMicrophone)
        } else {
            None
        }
    }

    /// A transcription test is recording.
    pub fn is_testing(&self) -> bool {
        self.testing
    }

    /// The job queue is moving to a new working folder: nothing can be recorded.
    pub fn is_moving(&self) -> bool {
        self.moving
    }

    /// Idle with the recorder free: device changes can be acted on now.
    fn recorder_free(&self) -> bool {
        self.phase == RecPhase::Idle && !self.testing
    }

    /// The current phase; the widget is drawn from it.
    pub fn phase(&self) -> &RecPhase {
        &self.phase
    }

    /// The settings the controller acts on (the runtime reads `Start`'s parameters here,
    /// so there is one copy).
    pub fn settings(&self) -> &Settings {
        &self.settings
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
                if !self.phase.is_idle_or_saved() {
                    self.request_stop(&mut out);
                }
            }
            Input::WidgetDiscard => self.on_discard(&mut out),
            Input::Quit => self.on_quit(now, &mut out),
            Input::Recorder(ev) => self.on_recorder(now, ev, &mut out),
            Input::DeviceChanged => {
                if self.recorder_free() {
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
                // The preferred microphone may have changed: prepare it now, or once the
                // current recording (or test) is over.
                if self.recorder_free() {
                    out.push(Effect::ListDevices);
                } else {
                    self.device_change_pending = true;
                }
            }
            Input::Revalidated(problems) => self.problems = problems,
            Input::MissingMicClosed => self.missing_mic_open = false,
            Input::TestStarted => self.testing = true,
            Input::TestEnded { reprepare } => {
                self.testing = false;
                if reprepare {
                    self.prepared = None;
                }
                if reprepare || self.device_change_pending {
                    self.device_change_pending = false;
                    out.push(Effect::ListDevices);
                }
            }
            Input::MoveStarted => self.moving = true,
            Input::MoveEnded => self.moving = false,
            Input::Tick => self.on_tick(now, &mut out),
        }
        out
    }

    fn on_hotkey(&mut self, out: &mut Vec<Effect>) {
        if self.testing {
            // The recorder is busy with the test; it ends within seconds.
            tracing::info!("hotkey ignored during a transcription test");
            return;
        }
        if self.moving {
            // Dropped, not kept for later: presses during a long move must not turn into
            // a recording, or a stop, once it ends. A notice says so: the user may be
            // speaking already.
            tracing::info!("hotkey ignored while the job queue moves");
            out.push(Effect::Notify(Notice::QueueMoving));
            return;
        }
        if !self.phase.is_idle_or_saved() {
            self.request_stop(out);
            return;
        }
        if self.missing_mic_open {
            out.push(Effect::FocusMissingMic);
            return;
        }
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
        if self.widget_visible {
            // "Saved" is still shown; the next note starts at once (§6.7).
            out.push(Effect::RepaintWidget);
        }
    }

    /// A stop while recording: at once when live, otherwise remembered until it is.
    fn request_stop(&mut self, out: &mut Vec<Effect>) {
        if let Some(stop) = self.phase.stop_requested_mut() {
            *stop = true;
        } else if matches!(self.phase, RecPhase::Live { .. }) {
            self.send_stop(out);
        }
    }

    fn send_stop(&mut self, out: &mut Vec<Effect>) {
        out.push(Effect::Recorder(RecorderCommand::Stop));
        self.phase = RecPhase::Finishing;
        out.push(Effect::RepaintWidget);
    }

    fn on_free_bytes(&mut self, free: u64, out: &mut Vec<Effect>) {
        if !matches!(self.phase, RecPhase::Checking { .. }) {
            return;
        }
        let s = &self.settings;
        let block = block_threshold(&s.disk.block, s.quality, s.recording_limit_min());
        match evaluate(free, s.disk.warn_bytes, block) {
            DiskStatus::Block => {
                out.push(Effect::ShowDiskBlocked { free, block });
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
        // A prepared device that is gone must be prepared again when it comes back.
        if let Some(id) = &self.prepared
            && !devices.iter().any(|d| &d.id == id)
        {
            self.prepared = None;
        }
        let selection = select_device(&self.settings.microphones, devices);
        // The window asked for a preferred microphone; one is here, so it has done its job.
        if self.missing_mic_open && matches!(selection, Selection::Use(_)) {
            self.missing_mic_open = false;
            out.push(Effect::CloseMissingMic);
        }
        match (&self.phase, selection) {
            (
                RecPhase::Checking { .. },
                Selection::NoPreferred {
                    connected,
                    same_name,
                },
            ) => {
                out.push(Effect::ShowMissingMic {
                    connected,
                    same_name,
                });
                self.missing_mic_open = true;
                self.go_idle(out);
            }
            (&RecPhase::Checking { stop_requested }, Selection::Use(d)) => {
                if !self.widget_visible {
                    out.push(Effect::ShowWidget);
                    self.widget_visible = true;
                }
                if self.prepared.as_deref() == Some(&d.id) && self.in_flight.is_empty() {
                    self.start_job(d.name, stop_requested, out);
                } else {
                    self.prepare(&d.id, out);
                    self.phase = RecPhase::Preparing {
                        stop_requested,
                        device: d.id,
                    };
                }
            }
            (RecPhase::Idle, Selection::Use(d)) if self.prepared.as_deref() != Some(&d.id) => {
                self.prepare(&d.id, out);
            }
            _ => {}
        }
    }

    /// Sends `Prepare` unless the newest one in flight is for the same device.
    fn prepare(&mut self, device_id: &str, out: &mut Vec<Effect>) {
        if self.in_flight.back().map(String::as_str) == Some(device_id) {
            return;
        }
        self.prepared = None;
        self.in_flight.push_back(device_id.to_owned());
        out.push(Effect::Recorder(RecorderCommand::Prepare {
            device_id: device_id.to_owned(),
        }));
    }

    fn start_job(&mut self, device_name: String, stop_requested: bool, out: &mut Vec<Effect>) {
        out.push(Effect::CreateJob { device_name });
        self.phase = RecPhase::Starting { stop_requested };
    }

    fn on_recorder(&mut self, now: Instant, ev: RecorderEvent, out: &mut Vec<Effect>) {
        match ev {
            RecorderEvent::Prepared { device_name } => {
                let Some(id) = self.in_flight.pop_front() else {
                    return;
                };
                // Only the newest Prepare decides what the recorder holds.
                if self.in_flight.is_empty() {
                    self.prepared = Some(id.clone());
                }
                if let RecPhase::Preparing {
                    stop_requested,
                    device,
                } = &self.phase
                    && *device == id
                    && self.in_flight.is_empty()
                {
                    let stop_requested = *stop_requested;
                    self.start_job(device_name, stop_requested, out);
                }
            }
            RecorderEvent::Live { device_name } => {
                if let RecPhase::Starting { stop_requested } = self.phase {
                    if stop_requested {
                        self.send_stop(out);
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

    /// An ending (`Stopped`, `DeviceLost`, `LimitReached`, `DiskBlocked`, `Interrupted`).
    /// Every ending completes the job: `complete_recording` removes it when nothing was
    /// kept (`duration_ms == 0`), and then the widget hides instead of showing "Saved".
    fn on_ending(&mut self, now: Instant, ev: RecorderEvent, out: &mut Vec<Effect>) {
        if !self.phase.has_job() {
            return;
        }
        let (notice, kept, needs_prepare) = match &ev {
            RecorderEvent::Stopped { duration_ms } => (None, *duration_ms > 0, false),
            RecorderEvent::DeviceLost { duration_ms } => {
                (Some(Notice::MicLost), *duration_ms > 0, true)
            }
            RecorderEvent::LimitReached { duration_ms } => {
                (Some(Notice::LimitReached), *duration_ms > 0, false)
            }
            RecorderEvent::DiskBlocked { duration_ms } => {
                (Some(Notice::DiskFull), *duration_ms > 0, false)
            }
            RecorderEvent::Interrupted { duration_ms, error } => (
                Some(Notice::RecordingInterrupted(error.clone())),
                *duration_ms > 0,
                // A read failure needs a new Prepare; a WAV write failure does not.
                !error.is_wav_write_failure(),
            ),
            _ => return,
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
        } else if kept {
            self.phase = RecPhase::Saved {
                until: now + SAVED_SHOWN,
            };
            out.push(Effect::RepaintWidget);
        } else {
            self.go_idle(out);
        }
    }

    fn on_error(&mut self, e: AudioError, out: &mut Vec<Effect>) {
        // A plain Error answers the oldest Prepare in flight, or a failed Start; either
        // way the device is no longer trusted. A recorder that is gone answers every
        // Prepare in flight at once: no other answer will come.
        let answered = if e == AudioError::RecorderGone {
            let device = match &self.phase {
                RecPhase::Preparing { device, .. } => Some(device.clone()),
                _ => None,
            };
            let all: Vec<_> = self.in_flight.drain(..).collect();
            device
                .filter(|d| all.contains(d))
                .or_else(|| all.into_iter().next())
        } else {
            self.in_flight.pop_front()
        };
        self.prepared = None;
        match &self.phase {
            RecPhase::Preparing { device, .. } => {
                if answered.as_ref() == Some(device) {
                    out.push(Effect::Notify(Notice::RecordingFailed(e)));
                    self.leave_or_exit(out);
                }
            }
            RecPhase::Starting { .. } if answered.is_none() => {
                // A failed Start leaves no WAV; the job directory goes.
                out.push(Effect::RemoveJob);
                out.push(Effect::Notify(Notice::RecordingFailed(e)));
                self.leave_or_exit(out);
            }
            // Audio may already be on disk while Live or Finishing: never remove it here;
            // the ending event decides.
            _ => {}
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
        if self.phase.has_job() {
            self.request_stop(out);
            self.quit_deadline = Some(now + QUIT_GUARD);
        } else {
            self.exit(out);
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

    /// Enters `Idle`: hides the widget if shown and handles a device change that came in
    /// while busy.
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
