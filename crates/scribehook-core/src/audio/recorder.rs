//! The recorder thread: owns a [`CaptureSource`], takes commands and writes a crash-safe
//! 16-bit mono WAV incrementally (downmix, then resample, then write).
//!
//! The recorder is file-level: it writes the WAV at `Start.path` and never creates or
//! enqueues jobs; that belongs to the orchestrator and the CLI.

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
/// re-opened once (and, after a second such wait, given up).
pub const START_WATCHDOG: Duration = Duration::from_millis(500);
/// How often free disk space is probed while recording.
pub const DISK_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// Commands to the recorder thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecorderCommand {
    /// Open (pre-initialise) the device. While recording, it is applied after the
    /// recording ends.
    Prepare { device_id: String },
    /// Start recording into `path`. Requires a successful `Prepare`.
    Start {
        path: PathBuf,
        quality: Quality,
        max_duration: Duration,
        block_bytes: u64,
    },
    /// Stop, finish and keep the WAV.
    Stop,
    /// Stop and delete the WAV. Emits no event.
    Discard,
}

/// Events from the recorder thread.
///
/// A `duration_ms` of 0 means nothing was recorded: the WAV has already been deleted and
/// the orchestrator must not create a job for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecorderEvent {
    /// The first captured audio has been written.
    Live {
        device_name: String,
    },
    Stopped {
        duration_ms: u64,
    },
    /// The device disappeared; the partial WAV is kept. A new `Prepare` is needed.
    DeviceLost {
        duration_ms: u64,
    },
    LimitReached {
        duration_ms: u64,
    },
    /// Free space fell below `block_bytes`; the WAV is kept.
    DiskBlocked {
        duration_ms: u64,
    },
    /// The recording (or the command) failed. After a WAV write error the WAV is kept.
    Error(AudioError),
}

/// Injectable dependencies of the recorder thread.
#[derive(Debug, Clone, Copy)]
pub struct RecorderOptions {
    /// Free-space probe for the disk guard.
    pub free_bytes: fn(&Path) -> io::Result<u64>,
    pub disk_check_interval: Duration,
}

impl Default for RecorderOptions {
    fn default() -> Self {
        Self {
            free_bytes: crate::disk::free_bytes,
            disk_check_interval: DISK_CHECK_INTERVAL,
        }
    }
}

/// Owner side of the recorder thread.
///
/// Dropping it disconnects the command channel: the thread finishes any active
/// recording (keeping the WAV) and exits; `drop` waits for that.
pub struct RecorderHandle {
    commands: Option<Sender<RecorderCommand>>,
    events: Receiver<RecorderEvent>,
    thread: Option<JoinHandle<()>>,
}

impl RecorderHandle {
    pub fn send(&self, c: RecorderCommand) {
        let sent = self.commands.as_ref().is_some_and(|tx| tx.send(c).is_ok());
        if !sent {
            tracing::warn!("recorder thread is gone; command dropped");
        }
    }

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
pub fn spawn_recorder(source: Box<dyn CaptureSource>) -> RecorderHandle {
    spawn_recorder_with(source, RecorderOptions::default())
}

/// Spawns the recorder thread. COM (MTA) is initialised on that thread, and the source is
/// only ever used there.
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
    /// Writing the WAV failed: finish best-effort and keep the file.
    WriteFailed(io::ErrorKind),
    /// The source failed mid-recording.
    Failed(AudioError),
}

impl End {
    fn into_event(self, duration_ms: u64) -> RecorderEvent {
        match self {
            End::Stopped => RecorderEvent::Stopped { duration_ms },
            End::DeviceLost => RecorderEvent::DeviceLost { duration_ms },
            End::LimitReached => RecorderEvent::LimitReached { duration_ms },
            End::DiskBlocked => RecorderEvent::DiskBlocked { duration_ms },
            End::WriteFailed(kind) => RecorderEvent::Error(AudioError::Io {
                op: "wav_write",
                kind,
            }),
            End::Failed(e) => RecorderEvent::Error(e),
        }
    }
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
}

impl Active {
    /// Downmix, resample and write, never past `max_samples`.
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
}

struct Recorder {
    source: Box<dyn CaptureSource>,
    opts: RecorderOptions,
    events: Sender<RecorderEvent>,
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
            RecorderCommand::Discard if recording => self.discard(),
            RecorderCommand::Stop | RecorderCommand::Discard => {
                tracing::warn!("Stop/Discard while idle ignored");
            }
        }
    }

    fn prepare(&mut self, device_id: String) {
        match self.source.open(&device_id) {
            Ok(()) => self.prepared = true,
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
        });
    }

    /// One read from the source, then the watchdog, limit and disk checks.
    fn pump(&mut self) {
        let Some(a) = self.active.as_mut() else {
            return;
        };
        self.buf.clear();
        match self.source.read(&mut self.buf) {
            Err(e) => return self.finish(End::Failed(e)),
            Ok(ReadOutcome::DeviceLost) => return self.finish(End::DeviceLost),
            Ok(ReadOutcome::Data) if !self.buf.is_empty() => {
                let mono = downmix(&self.buf, a.channels);
                let out = a.resampler.process(&mono);
                if let Err(e) = a.write(&out) {
                    return self.finish(End::WriteFailed(e.kind()));
                }
                if !a.live {
                    a.live = true;
                    let _ = self.events.send(RecorderEvent::Live {
                        device_name: self.source.device_name(),
                    });
                }
            }
            Ok(_) => {}
        }
        let Some(a) = self.active.as_mut() else {
            return;
        };
        if a.written >= a.max_samples {
            return self.finish(End::LimitReached);
        }
        if !a.live && a.watchdog_since.elapsed() >= START_WATCHDOG {
            return self.watchdog();
        }
        let now = Instant::now();
        if now >= a.next_disk_check {
            a.next_disk_check = now + self.opts.disk_check_interval;
            match (self.opts.free_bytes)(&a.path) {
                Ok(free) if free < a.block_bytes => self.finish(End::DiskBlocked),
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(kind = ?e.kind(), "disk probe failed; recording continues");
                }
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
        let id = self.device_id.clone().unwrap_or_default();
        let restarted = self.source.open(&id).and_then(|()| {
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

    /// End a recording that has no audio: delete the WAV and report `e`.
    fn abandon(&mut self, e: AudioError) {
        let Some(a) = self.active.take() else {
            return;
        };
        self.source.stop();
        drop(a.sink);
        remove_wav(&a.path);
        self.emit(RecorderEvent::Error(e));
        self.after_recording();
    }

    fn discard(&mut self) {
        let Some(a) = self.active.take() else {
            return;
        };
        self.source.stop();
        drop(a.sink);
        remove_wav(&a.path);
        self.after_recording();
    }

    /// Flush the resampler, finish the WAV and report. A WAV with 0 ms of audio is
    /// deleted (the event then carries `duration_ms: 0`), except after a write error.
    fn finish(&mut self, end: End) {
        let Some(mut a) = self.active.take() else {
            return;
        };
        self.source.stop();
        let tail = a.resampler.flush();
        let tail_written = a.write(&tail);
        let result = tail_written.and(a.sink.finish());
        match &end {
            End::DeviceLost => {
                tracing::warn!("capture device lost; partial WAV kept");
                self.prepared = false;
            }
            End::Failed(e) => tracing::warn!(error = %e, "capture failed; partial WAV kept"),
            End::WriteFailed(kind) => tracing::warn!(?kind, "WAV write failed; file kept"),
            _ => {}
        }
        let event = match result {
            Ok(duration_ms) => {
                if duration_ms == 0 && !matches!(end, End::WriteFailed(_)) {
                    remove_wav(&a.path);
                }
                end.into_event(duration_ms)
            }
            Err(e) => {
                tracing::warn!(kind = ?e.kind(), "finishing the WAV failed; file kept");
                let kind = match end {
                    End::WriteFailed(kind) => kind,
                    _ => e.kind(),
                };
                RecorderEvent::Error(AudioError::Io {
                    op: "wav_write",
                    kind,
                })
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
