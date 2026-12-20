//! The recorder thread: owns a [`CaptureSource`], takes commands and writes a crash-safe
//! 16-bit mono WAV incrementally (downmix, then resample, then write).
//!
//! The recorder is file-level: it writes the WAV at `Start.path` and never creates or
//! enqueues jobs. The orchestrator does that, and hands every ending to
//! [`crate::jobs::complete_recording`], which decides whether the audio is kept.

use super::AudioError;
use super::capture::{CaptureFormat, CaptureSource, ReadOutcome};
use super::dsp::{Resampler, downmix};
use super::wav::WavSink;
use crate::settings::Quality;
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use std::io;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Time allowed for the first non-empty buffer after a start before the device is
/// re-opened once (and, after a second such wait, given up). A Bluetooth headset
/// switches to its hands-free profile when capture starts, which often takes one to
/// three seconds: a shorter wait re-opened it mid-switch, restarting the switch, and
/// the note failed as "microphone not responding" with the headset fine.
pub const START_WATCHDOG: Duration = Duration::from_millis(3000);
/// How often free disk space is probed while recording.
pub const DISK_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// Commands to the recorder thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecorderCommand {
    /// Open (pre-initialise) the device. While recording, it is applied after the
    /// recording ends.
    Prepare { device_id: String },
    /// Start recording into `path`. Requires a successful `Prepare`. On failure an
    /// `Error` is emitted and no WAV is left behind.
    Start {
        /// WAV to create (truncated if it exists).
        path: PathBuf,
        /// Output sample rate of the WAV.
        quality: Quality,
        /// Limit measured in written audio (not wall time); reaching it ends the
        /// recording with `LimitReached`.
        max_duration: Duration,
        /// Free-space floor: checked every `disk_check_interval`; below it the recording
        /// ends with `DiskBlocked`.
        block_bytes: u64,
    },
    /// Stop, finish and keep the WAV.
    Stop,
    /// Stop and delete the WAV. Emits no event.
    Discard,
    /// A new free-space floor for the recording in progress (the settings changed),
    /// checked at once. Ignored while idle: the next Start brings its own.
    SetBlock {
        /// The new floor, in bytes.
        block_bytes: u64,
    },
}

/// Events from the recorder thread.
///
/// Orchestration contract:
/// - Every ending that keeps audio carries `duration_ms` (`Stopped`, `DeviceLost`,
///   `LimitReached`, `DiskBlocked`, `Interrupted`).
/// - `duration_ms == 0` if and only if no WAV is kept (nothing, or under 1 ms, was
///   written): the WAV has already been deleted and no job must be created for it.
/// - A plain `Error` means nothing was kept: a failed `Prepare` or `Start`, `NotPrepared`,
///   a failed device re-open or restart by the start watchdog, or `MicNotResponding`. A
///   failed `Start` leaves no WAV, so the caller removes its job directory.
/// - After a device loss or read failure, including one in the final read on `Stop`,
///   a new `Prepare` is required.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecorderEvent {
    /// `Prepare` succeeded (also when a deferred `Prepare` is applied after a recording).
    Prepared { device_name: String },
    /// The first captured audio has been written.
    Live { device_name: String },
    /// Ended by `Stop` (or by dropping the handle); the WAV is kept.
    Stopped { duration_ms: u64 },
    /// The device disappeared; the partial WAV is kept. A new `Prepare` is needed.
    DeviceLost { duration_ms: u64 },
    /// The written audio reached `max_duration`; the WAV is kept and holds exactly that.
    LimitReached { duration_ms: u64 },
    /// Free space fell below `block_bytes`; the WAV is kept.
    DiskBlocked { duration_ms: u64 },
    /// The recording ended on a failure but the WAV is kept: a source read error (a new
    /// `Prepare` is then needed) or a WAV write/finish error
    /// (`Io { op: "wav_write" | "wav_finish", .. }`).
    Interrupted { duration_ms: u64, error: AudioError },
    /// A command failed and nothing was kept (see the contract above).
    Error(AudioError),
}

/// Injectable dependencies of the recorder thread.
#[derive(Debug, Clone, Copy)]
pub struct RecorderOptions {
    /// Free-space probe for the disk guard.
    pub free_bytes: fn(&Path) -> io::Result<u64>,
    /// How often `free_bytes` is probed while recording.
    pub disk_check_interval: Duration,
    /// Each wait for the first data of a start ([`START_WATCHDOG`]).
    pub start_watchdog: Duration,
}

impl Default for RecorderOptions {
    fn default() -> Self {
        Self {
            free_bytes: crate::disk::free_bytes,
            disk_check_interval: DISK_CHECK_INTERVAL,
            start_watchdog: START_WATCHDOG,
        }
    }
}

/// Owner side of the recorder thread.
///
/// Dropping it disconnects the command channel: the thread finishes any active
/// recording (keeping the WAV) and exits. `drop` blocks until the thread has ended, so
/// drop it off the UI thread or at shutdown.
pub struct RecorderHandle {
    commands: Option<Sender<RecorderCommand>>,
    events: Receiver<RecorderEvent>,
    thread: Option<JoinHandle<()>>,
}

impl RecorderHandle {
    /// Queue a command; it never blocks. Dropped with a warning if the thread is gone.
    pub fn send(&self, c: RecorderCommand) {
        let sent = self.commands.as_ref().is_some_and(|tx| tx.send(c).is_ok());
        if !sent {
            tracing::warn!("recorder thread is gone; command dropped");
        }
    }

    /// Events from the recorder thread, in the order they happened.
    pub fn events(&self) -> &Receiver<RecorderEvent> {
        &self.events
    }
}

impl Drop for RecorderHandle {
    fn drop(&mut self) {
        self.commands = None;
        if let Some(t) = self.thread.take()
            && t.join().is_err()
        {
            tracing::warn!("recorder thread panicked");
        }
    }
}

/// Spawns the recorder thread with the default options.
///
/// Hand over a source that has not been opened yet: `open` must run on the recorder thread
/// (see [`WasapiSource`](super::capture::WasapiSource)).
pub fn spawn_recorder(source: Box<dyn CaptureSource>) -> RecorderHandle {
    spawn_recorder_with(source, RecorderOptions::default())
}

/// Spawns the recorder thread. COM (MTA) is initialised on that thread, and the source is
/// only ever used there. As with [`spawn_recorder`], the source must not be opened yet.
pub fn spawn_recorder_with(
    source: Box<dyn CaptureSource>,
    opts: RecorderOptions,
) -> RecorderHandle {
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
    let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
    let thread = std::thread::Builder::new()
        .name("recorder".into())
        .spawn(move || run(source, opts, &cmd_rx, ev_tx))
        .expect("spawn recorder thread");
    RecorderHandle {
        commands: Some(cmd_tx),
        events: ev_rx,
        thread: Some(thread),
    }
}

fn run(
    source: Box<dyn CaptureSource>,
    opts: RecorderOptions,
    commands: &Receiver<RecorderCommand>,
    events: Sender<RecorderEvent>,
) {
    let hr = wasapi::initialize_mta();
    if hr.is_err() {
        tracing::warn!(code = hr.0, "recorder COM init failed");
    }
    // `run` consumes the recorder, so the source and its COM objects are released here.
    Recorder::new(source, opts, events).run(commands);
    if hr.is_ok() {
        // SAFETY: balances the successful `initialize_mta` above (S_FALSE counts as
        // success) on this same thread, after the source has released its COM objects.
        unsafe { wasapi::deinitialize() };
    }
}

fn io_error(op: &'static str) -> impl Fn(io::Error) -> AudioError {
    move |e| AudioError::Io { op, kind: e.kind() }
}

fn remove_wav(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(kind = ?e.kind(), "could not delete WAV");
    }
}

/// Why a recording ends.
enum End {
    Stopped,
    DeviceLost,
    LimitReached,
    DiskBlocked,
    /// The source failed mid-recording (not a device loss); the client is presumed dead.
    ReadFailed(AudioError),
    /// Writing the WAV failed; finish best-effort and keep the file.
    WriteFailed(AudioError),
}

/// Outcome of one read-and-write step.
enum Step {
    Wrote,
    Nothing,
    Lost,
    ReadFailed(AudioError),
    WriteFailed(AudioError),
}

struct Active {
    path: PathBuf,
    sink: WavSink,
    resampler: Resampler,
    rate: u32,
    channels: u16,
    max_samples: u64,
    written: u64,
    block_bytes: u64,
    live: bool,
    watchdog_since: Instant,
    retried: bool,
    next_disk_check: Instant,
    /// The free-space probe failed in this recording (logged once, not every probe).
    disk_probe_failed: bool,
}

impl Active {
    /// Write already-resampled mono samples, never past `max_samples`.
    fn write(&mut self, mono: &[f32]) -> io::Result<()> {
        let room = usize::try_from(self.max_samples - self.written).unwrap_or(usize::MAX);
        let chunk = &mono[..mono.len().min(room)];
        self.sink.write(chunk)?;
        self.written += chunk.len() as u64;
        Ok(())
    }

    fn reformat(&mut self, format: CaptureFormat) -> Result<(), AudioError> {
        self.resampler =
            Resampler::new(format.sample_rate, self.rate).map_err(io_error("resampler"))?;
        self.channels = format.channels;
        Ok(())
    }

    /// One source read, then downmix, resample and write.
    fn capture_step(&mut self, source: &mut dyn CaptureSource, buf: &mut Vec<f32>) -> Step {
        buf.clear();
        match source.read(buf) {
            Err(e) => Step::ReadFailed(e),
            Ok(ReadOutcome::DeviceLost) => Step::Lost,
            Ok(ReadOutcome::Data) if !buf.is_empty() => {
                let mono = downmix(buf, self.channels);
                let out = self.resampler.process(&mono);
                match self.write(&out) {
                    Ok(()) => Step::Wrote,
                    Err(e) => Step::WriteFailed(io_error("wav_write")(e)),
                }
            }
            Ok(_) => Step::Nothing,
        }
    }
}

struct Recorder {
    source: Box<dyn CaptureSource>,
    opts: RecorderOptions,
    events: Sender<RecorderEvent>,
    /// Id of the last `Prepare`; always `Some` while `prepared`.
    device_id: Option<String>,
    prepared: bool,
    pending_prepare: Option<String>,
    active: Option<Active>,
    buf: Vec<f32>,
}

impl Recorder {
    fn new(
        source: Box<dyn CaptureSource>,
        opts: RecorderOptions,
        events: Sender<RecorderEvent>,
    ) -> Self {
        Self {
            source,
            opts,
            events,
            device_id: None,
            prepared: false,
            pending_prepare: None,
            active: None,
            buf: Vec::new(),
        }
    }

    fn emit(&self, e: RecorderEvent) {
        // The handle may be gone (shutdown); nothing left to tell.
        let _ = self.events.send(e);
    }

    fn run(mut self, commands: &Receiver<RecorderCommand>) {
        loop {
            if self.active.is_none() {
                match commands.recv() {
                    Ok(c) => self.handle(c),
                    Err(_) => return,
                }
                continue;
            }
            match commands.try_recv() {
                Ok(c) => self.handle(c),
                Err(TryRecvError::Empty) => self.pump(),
                Err(TryRecvError::Disconnected) => {
                    self.finish(End::Stopped);
                    return;
                }
            }
        }
    }

    fn handle(&mut self, c: RecorderCommand) {
        let recording = self.active.is_some();
        match c {
            RecorderCommand::Prepare { device_id } if recording => {
                self.pending_prepare = Some(device_id);
            }
            RecorderCommand::Prepare { device_id } => self.prepare(device_id),
            RecorderCommand::Start { .. } if recording => {
                tracing::warn!("Start while recording ignored");
            }
            RecorderCommand::Start {
                path,
                quality,
                max_duration,
                block_bytes,
            } => self.start(path, quality, max_duration, block_bytes),
            RecorderCommand::Stop if recording => self.finish(End::Stopped),
            RecorderCommand::Discard if recording => {
                self.stop_and_delete();
                self.after_recording();
            }
            RecorderCommand::Stop | RecorderCommand::Discard => {
                tracing::warn!("Stop/Discard while idle ignored");
            }
            RecorderCommand::SetBlock { block_bytes } => {
                if let Some(a) = self.active.as_mut() {
                    a.block_bytes = block_bytes;
                    // Checked on the next pass, not after the usual interval.
                    a.next_disk_check = Instant::now();
                }
            }
        }
    }

    fn prepare(&mut self, device_id: String) {
        match self.source.open(&device_id) {
            Ok(()) => {
                self.prepared = true;
                self.emit(RecorderEvent::Prepared {
                    device_name: self.source.device_name(),
                });
            }
            Err(e) => {
                self.prepared = false;
                tracing::warn!(error = %e, "capture device open failed");
                self.emit(RecorderEvent::Error(e));
            }
        }
        self.device_id = Some(device_id);
    }

    fn start(&mut self, path: PathBuf, quality: Quality, max_duration: Duration, block_bytes: u64) {
        if !self.prepared {
            self.emit(RecorderEvent::Error(AudioError::NotPrepared));
            return;
        }
        let format = match self.source.start() {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = %e, "capture start failed");
                self.emit(RecorderEvent::Error(e));
                return;
            }
        };
        let rate = quality.sample_rate();
        let begun = Resampler::new(format.sample_rate, rate)
            .map_err(io_error("resampler"))
            .and_then(|resampler| {
                let sink = WavSink::create(&path, rate).map_err(io_error("wav_create"))?;
                Ok((resampler, sink))
            });
        let (resampler, sink) = match begun {
            Ok(v) => v,
            Err(e) => {
                self.source.stop();
                // A failed Start leaves no WAV behind.
                remove_wav(&path);
                self.emit(RecorderEvent::Error(e));
                return;
            }
        };
        let max_ms = u64::try_from(max_duration.as_millis()).unwrap_or(u64::MAX);
        let now = Instant::now();
        self.active = Some(Active {
            path,
            sink,
            resampler,
            rate,
            channels: format.channels,
            max_samples: max_ms.saturating_mul(u64::from(rate)) / 1000,
            written: 0,
            block_bytes,
            live: false,
            watchdog_since: now,
            retried: false,
            next_disk_check: now + self.opts.disk_check_interval,
            disk_probe_failed: false,
        });
    }

    /// One read from the source, then the limit, watchdog and disk checks.
    fn pump(&mut self) {
        let Some(a) = self.active.as_mut() else {
            return;
        };
        match a.capture_step(&mut *self.source, &mut self.buf) {
            Step::ReadFailed(e) => return self.finish(End::ReadFailed(e)),
            Step::Lost => return self.finish(End::DeviceLost),
            Step::WriteFailed(e) => return self.finish(End::WriteFailed(e)),
            Step::Wrote if !a.live => {
                a.live = true;
                // `a` still borrows `self.active`, so send through the field rather than
                // `self.emit` (which borrows all of `self`).
                let _ = self.events.send(RecorderEvent::Live {
                    device_name: self.source.device_name(),
                });
            }
            Step::Wrote | Step::Nothing => {}
        }
        if a.written >= a.max_samples {
            return self.finish(End::LimitReached);
        }
        if !a.live && a.watchdog_since.elapsed() >= self.opts.start_watchdog {
            return self.watchdog();
        }
        let now = Instant::now();
        if now >= a.next_disk_check {
            a.next_disk_check = now + self.opts.disk_check_interval;
            match (self.opts.free_bytes)(&a.path) {
                Ok(free) if free < a.block_bytes => self.finish(End::DiskBlocked),
                Ok(_) => {}
                Err(e) if !a.disk_probe_failed => {
                    a.disk_probe_failed = true;
                    tracing::warn!(kind = ?e.kind(), "disk probe failed; recording continues");
                }
                Err(_) => {}
            }
        }
    }

    /// No data since the start: re-open the device and start again once, then give up.
    fn watchdog(&mut self) {
        let Some(a) = self.active.as_mut() else {
            return;
        };
        if a.retried {
            tracing::warn!("no capture data after re-open; microphone not responding");
            return self.abandon(AudioError::MicNotResponding);
        }
        tracing::warn!("no capture data after start; re-opening the device");
        a.retried = true;
        self.source.stop();
        let id = self
            .device_id
            .as_deref()
            .expect("a recording starts only when prepared, and Prepare stores the id");
        let restarted = self.source.open(id).and_then(|()| {
            let format = self.source.start()?;
            a.reformat(format)
        });
        match restarted {
            Ok(()) => a.watchdog_since = Instant::now(),
            Err(e) => {
                self.prepared = false;
                self.abandon(e);
            }
        }
    }

    /// Stop the source, close and delete the WAV of the active recording, if any.
    fn stop_and_delete(&mut self) {
        let Some(a) = self.active.take() else {
            return;
        };
        self.source.stop();
        drop(a.sink);
        remove_wav(&a.path);
    }

    /// End a recording that has no audio: delete the WAV and report `e`.
    fn abandon(&mut self, e: AudioError) {
        self.stop_and_delete();
        self.emit(RecorderEvent::Error(e));
        self.after_recording();
    }

    /// Finish the WAV and report. On `Stop` (and handle drop) the source is read once
    /// more first, so audio captured since the last read is kept. Then the resampler is
    /// flushed. A WAV whose floored duration is 0 ms is deleted (the event carries
    /// `duration_ms: 0`).
    fn finish(&mut self, end: End) {
        let Some(mut a) = self.active.take() else {
            return;
        };
        let end = match end {
            End::Stopped => match a.capture_step(&mut *self.source, &mut self.buf) {
                Step::WriteFailed(e) => End::WriteFailed(e),
                // A loss or read error here still ends as a plain `Stopped`, but the
                // client is presumed dead, so a new `Prepare` is required.
                Step::Lost | Step::ReadFailed(_) => {
                    tracing::warn!("capture failed during the final drain; Prepare required");
                    self.prepared = false;
                    End::Stopped
                }
                Step::Wrote | Step::Nothing => End::Stopped,
            },
            other => other,
        };
        self.source.stop();
        let mut error = match end {
            End::DeviceLost => {
                tracing::warn!("capture device lost; partial WAV kept");
                self.prepared = false;
                None
            }
            End::ReadFailed(ref e) => {
                tracing::warn!(error = %e, "capture failed; partial WAV kept");
                self.prepared = false;
                Some(e.clone())
            }
            End::WriteFailed(ref e) => {
                tracing::warn!(error = %e, "WAV write failed; file kept");
                Some(e.clone())
            }
            _ => None,
        };
        let tail = a.resampler.flush();
        if let Err(e) = a.write(&tail) {
            error.get_or_insert(io_error("wav_write")(e));
        }
        let duration_ms = a.sink.duration_ms();
        if let Err(e) = a.sink.finish() {
            tracing::warn!(kind = ?e.kind(), "finishing the WAV failed; file kept");
            error.get_or_insert(io_error("wav_finish")(e));
        }
        // Contract: `duration_ms == 0` <=> no WAV is kept (also under 1 ms of audio).
        if duration_ms == 0 {
            remove_wav(&a.path);
        }
        let event = match (error, end) {
            (Some(error), _) => RecorderEvent::Interrupted { duration_ms, error },
            (None, End::Stopped) => RecorderEvent::Stopped { duration_ms },
            (None, End::DeviceLost) => RecorderEvent::DeviceLost { duration_ms },
            (None, End::LimitReached) => RecorderEvent::LimitReached { duration_ms },
            (None, End::DiskBlocked) => RecorderEvent::DiskBlocked { duration_ms },
            (None, End::ReadFailed(error) | End::WriteFailed(error)) => {
                RecorderEvent::Interrupted { duration_ms, error }
            }
        };
        self.emit(event);
        self.after_recording();
    }

    fn after_recording(&mut self) {
        if let Some(id) = self.pending_prepare.take() {
            self.prepare(id);
        }
    }
}
