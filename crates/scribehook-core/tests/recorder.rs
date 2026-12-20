use crossbeam_channel::RecvTimeoutError;
use scribehook_core::audio::AudioError;
use scribehook_core::audio::capture::{CaptureFormat, CaptureSource, ReadOutcome};
use scribehook_core::audio::recorder::{
    RecorderCommand, RecorderEvent, RecorderHandle, RecorderOptions, spawn_recorder,
    spawn_recorder_with,
};
use scribehook_core::audio::wav::pcm_data_range;
use scribehook_core::settings::Quality;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const FAKE_RATE: u32 = 44_100;
const FAKE_CHANNELS: u16 = 2;
const FAKE_NAME: &str = "Fake Mic";
/// Generous wait for events, so a loaded machine does not make the tests flaky.
const WAIT: Duration = Duration::from_secs(5);
const TOLERANCE_MS: i64 = 150;
const LONG: Duration = Duration::from_secs(600);

#[derive(Clone, Default)]
struct FakeConfig {
    /// `(k, ms)`: after the k-th `start` (1-based), `read` returns `Empty` for `ms`.
    empty_after_start: Option<(usize, u64)>,
    /// After this many `Data` reads, `read` returns `DeviceLost`.
    lose_after_reads: Option<usize>,
    /// `read` never returns data.
    never_data: bool,
    /// After this many `Data` reads, `read` returns `Err(READ_ERROR)`.
    err_after_reads: Option<usize>,
    /// The n-th `open` (1-based) and every later one fails with `DeviceNotFound`.
    fail_open_from: Option<usize>,
    /// Test-driven reads: each `read` blocks for one token and does exactly what it says.
    /// Commands sent before a token are seen by the recorder before the next read.
    gate: Option<crossbeam_channel::Receiver<Token>>,
}

#[derive(Debug, Clone, Copy)]
enum Token {
    /// Append this many stereo frames of sine.
    Data(u64),
    Empty,
    Lost,
}

const READ_ERROR: AudioError = AudioError::Backend {
    op: "read",
    code: 0x8000_4005_u32 as i32,
};

/// 44.1 kHz stereo sine paced by real elapsed time, so durations track the wall clock.
struct FakeSource {
    cfg: FakeConfig,
    opens: Arc<AtomicUsize>,
    starts: usize,
    data_from: Option<Instant>,
    frames_out: u64,
    data_reads: usize,
}

impl FakeSource {
    fn new(cfg: FakeConfig) -> (Self, Arc<AtomicUsize>) {
        let opens = Arc::new(AtomicUsize::new(0));
        let src = Self {
            cfg,
            opens: opens.clone(),
            starts: 0,
            data_from: None,
            frames_out: 0,
            data_reads: 0,
        };
        (src, opens)
    }
}

impl CaptureSource for FakeSource {
    fn open(&mut self, _device_id: &str) -> Result<(), AudioError> {
        let n = self.opens.fetch_add(1, Ordering::SeqCst) + 1;
        if self.cfg.fail_open_from.is_some_and(|from| n >= from) {
            return Err(AudioError::DeviceNotFound);
        }
        Ok(())
    }

    fn start(&mut self) -> Result<CaptureFormat, AudioError> {
        self.starts += 1;
        let empty_ms = match self.cfg.empty_after_start {
            Some((k, ms)) if k == self.starts => ms,
            _ => 0,
        };
        self.data_from = Some(Instant::now() + Duration::from_millis(empty_ms));
        self.frames_out = 0;
        Ok(CaptureFormat {
            sample_rate: FAKE_RATE,
            channels: FAKE_CHANNELS,
        })
    }

    fn read(&mut self, out: &mut Vec<f32>) -> Result<ReadOutcome, AudioError> {
        if let Some(gate) = &self.cfg.gate {
            return Ok(match gate.recv_timeout(WAIT) {
                Ok(Token::Data(frames)) => {
                    out.extend(std::iter::repeat_n(0.25, (frames * 2) as usize));
                    ReadOutcome::Data
                }
                Ok(Token::Lost) => ReadOutcome::DeviceLost,
                Ok(Token::Empty) | Err(_) => ReadOutcome::Empty,
            });
        }
        std::thread::sleep(Duration::from_millis(10));
        let Some(from) = self.data_from else {
            return Ok(ReadOutcome::Empty);
        };
        if self.cfg.never_data || Instant::now() < from {
            return Ok(ReadOutcome::Empty);
        }
        if self
            .cfg
            .lose_after_reads
            .is_some_and(|n| self.data_reads >= n)
        {
            return Ok(ReadOutcome::DeviceLost);
        }
        if self
            .cfg
            .err_after_reads
            .is_some_and(|n| self.data_reads >= n)
        {
            return Err(READ_ERROR);
        }
        let due = (from.elapsed().as_secs_f64() * f64::from(FAKE_RATE)) as u64;
        if due <= self.frames_out {
            return Ok(ReadOutcome::Empty);
        }
        for i in self.frames_out..due {
            let s = (i as f32 * 440.0 * std::f32::consts::TAU / FAKE_RATE as f32).sin() * 0.5;
            out.extend(std::iter::repeat_n(s, usize::from(FAKE_CHANNELS)));
        }
        self.frames_out = due;
        self.data_reads += 1;
        Ok(ReadOutcome::Data)
    }

    fn stop(&mut self) {
        self.data_from = None;
    }

    fn device_name(&self) -> String {
        FAKE_NAME.to_owned()
    }
}

fn start_cmd(path: &Path, max_duration: Duration) -> RecorderCommand {
    RecorderCommand::Start {
        path: path.to_path_buf(),
        quality: Quality::Khz16,
        max_duration,
        block_bytes: 1_000,
    }
}

fn send_prepare(h: &RecorderHandle) {
    h.send(RecorderCommand::Prepare {
        device_id: "fake-id".into(),
    });
}

fn expect_prepared(h: &RecorderHandle) {
    match recv(h) {
        RecorderEvent::Prepared { device_name } => assert_eq!(device_name, FAKE_NAME),
        other => panic!("expected Prepared, got {other:?}"),
    }
}

fn prepare(h: &RecorderHandle) {
    send_prepare(h);
    expect_prepared(h);
}

fn recv(h: &RecorderHandle) -> RecorderEvent {
    h.events().recv_timeout(WAIT).expect("event expected")
}

fn expect_live(h: &RecorderHandle) {
    match recv(h) {
        RecorderEvent::Live { device_name } => assert_eq!(device_name, FAKE_NAME),
        other => panic!("expected Live, got {other:?}"),
    }
}

/// Duration of a finished 16 kHz mono 16-bit WAV, from its header, in ms.
fn wav_ms(p: &Path) -> u64 {
    let r = hound::WavReader::open(p).unwrap();
    assert_eq!(r.spec().sample_rate, 16_000);
    assert_eq!(r.spec().channels, 1);
    assert_eq!(r.spec().bits_per_sample, 16);
    u64::from(r.duration()) * 1000 / 16_000
}

fn assert_near(actual: u64, expected: u64) {
    let diff = actual as i64 - expected as i64;
    assert!(
        diff.abs() <= TOLERANCE_MS,
        "{actual} ms not within ±{TOLERANCE_MS} ms of {expected} ms"
    );
}

fn tmp_wav() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("rec.wav");
    (dir, p)
}

#[test]
fn start_emits_live_then_stop_writes_wav() {
    let (_dir, p) = tmp_wav();
    let (src, _) = FakeSource::new(FakeConfig::default());
    let h = spawn_recorder(Box::new(src));
    prepare(&h);
    let t0 = Instant::now();
    h.send(start_cmd(&p, LONG));
    expect_live(&h);
    std::thread::sleep(Duration::from_millis(600));
    let before_stop = t0.elapsed().as_millis() as u64;
    h.send(RecorderCommand::Stop);
    let RecorderEvent::Stopped { duration_ms } = recv(&h) else {
        panic!("expected Stopped")
    };
    let after_stop = t0.elapsed().as_millis() as u64;
    // Audio runs from Start until Stop is processed, somewhere in [before, after].
    assert!(
        duration_ms + TOLERANCE_MS as u64 >= before_stop
            && duration_ms <= after_stop + TOLERANCE_MS as u64,
        "{duration_ms} ms outside [{before_stop}, {after_stop}] ± {TOLERANCE_MS} ms"
    );
    assert_eq!(wav_ms(&p), duration_ms);
}

#[test]
fn discard_deletes_file() {
    let (_dir, p) = tmp_wav();
    let (src, _) = FakeSource::new(FakeConfig::default());
    let h = spawn_recorder(Box::new(src));
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    expect_live(&h);
    std::thread::sleep(Duration::from_millis(200));
    assert!(p.exists());
    h.send(RecorderCommand::Discard);
    let deadline = Instant::now() + WAIT;
    while p.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!p.exists(), "WAV must be deleted");
    assert_eq!(
        h.events().recv_timeout(Duration::from_millis(300)),
        Err(RecvTimeoutError::Timeout),
        "Discard emits no event"
    );
}

#[test]
fn device_lost_keeps_partial_wav() {
    let (_dir, p) = tmp_wav();
    let (src, _) = FakeSource::new(FakeConfig {
        lose_after_reads: Some(20),
        ..FakeConfig::default()
    });
    let h = spawn_recorder(Box::new(src));
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    expect_live(&h);
    let RecorderEvent::DeviceLost { duration_ms } = recv(&h) else {
        panic!("expected DeviceLost")
    };
    assert!(duration_ms > 0);
    assert_eq!(wav_ms(&p), duration_ms);
}

#[test]
fn limit_reached_stops_automatically() {
    let (_dir, p) = tmp_wav();
    let (src, _) = FakeSource::new(FakeConfig::default());
    let h = spawn_recorder(Box::new(src));
    prepare(&h);
    h.send(start_cmd(&p, Duration::from_millis(300)));
    expect_live(&h);
    let RecorderEvent::LimitReached { duration_ms } = recv(&h) else {
        panic!("expected LimitReached")
    };
    assert_near(duration_ms, 300);
    assert_eq!(wav_ms(&p), duration_ms);
}

/// The start watchdog of the watchdog tests, shorter than the real one so they run fast.
const WATCHDOG: Duration = Duration::from_millis(500);

fn short_watchdog() -> RecorderOptions {
    RecorderOptions {
        start_watchdog: WATCHDOG,
        ..RecorderOptions::default()
    }
}

#[test]
fn a_bluetooth_like_slow_start_is_waited_for_without_a_reopen() {
    let (_dir, p) = tmp_wav();
    // No data for 1.5 s after the start, as a headset switching profiles.
    let (src, opens) = FakeSource::new(FakeConfig {
        empty_after_start: Some((1, 1500)),
        ..FakeConfig::default()
    });
    let h = spawn_recorder(Box::new(src));
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    expect_live(&h);
    assert_eq!(opens.load(Ordering::SeqCst), 1, "Prepare only, no re-open");
    h.send(RecorderCommand::Stop);
    let RecorderEvent::Stopped { .. } = recv(&h) else {
        panic!("expected Stopped")
    };
}

#[test]
fn watchdog_reinitialises_when_first_start_gives_no_data() {
    let (_dir, p) = tmp_wav();
    let (src, opens) = FakeSource::new(FakeConfig {
        empty_after_start: Some((1, 700)),
        ..FakeConfig::default()
    });
    let h = spawn_recorder_with(Box::new(src), short_watchdog());
    prepare(&h);
    let t0 = Instant::now();
    h.send(start_cmd(&p, LONG));
    expect_live(&h);
    assert!(
        t0.elapsed() >= WATCHDOG,
        "Live only after the watchdog re-open"
    );
    assert_eq!(opens.load(Ordering::SeqCst), 2, "Prepare + one re-open");
    h.send(RecorderCommand::Stop);
    let RecorderEvent::Stopped { duration_ms } = recv(&h) else {
        panic!("expected Stopped")
    };
    assert_eq!(wav_ms(&p), duration_ms);
}

#[test]
fn watchdog_gives_up_with_mic_not_responding() {
    let (_dir, p) = tmp_wav();
    let (src, opens) = FakeSource::new(FakeConfig {
        never_data: true,
        ..FakeConfig::default()
    });
    let h = spawn_recorder_with(Box::new(src), short_watchdog());
    prepare(&h);
    let t0 = Instant::now();
    h.send(start_cmd(&p, LONG));
    assert_eq!(recv(&h), RecorderEvent::Error(AudioError::MicNotResponding));
    let ms = t0.elapsed().as_millis();
    assert!((950..=1500).contains(&ms), "gave up after {ms} ms");
    assert_eq!(opens.load(Ordering::SeqCst), 2);
    assert!(!p.exists(), "empty WAV must be deleted");
}

static GUARD_FREE: AtomicU64 = AtomicU64::new(u64::MAX);

fn guard_free(_: &Path) -> io::Result<u64> {
    Ok(GUARD_FREE.load(Ordering::SeqCst))
}

#[test]
fn disk_guard_stops_and_keeps_wav() {
    let (_dir, p) = tmp_wav();
    let (src, _) = FakeSource::new(FakeConfig::default());
    let h = spawn_recorder_with(
        Box::new(src),
        RecorderOptions {
            free_bytes: guard_free,
            disk_check_interval: Duration::from_millis(20),
            ..RecorderOptions::default()
        },
    );
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    expect_live(&h);
    std::thread::sleep(Duration::from_millis(200));
    GUARD_FREE.store(10, Ordering::SeqCst);
    let RecorderEvent::DiskBlocked { duration_ms } = recv(&h) else {
        panic!("expected DiskBlocked")
    };
    assert!(duration_ms > 0);
    assert_eq!(wav_ms(&p), duration_ms);
}

static PLENTY_FREE: AtomicU64 = AtomicU64::new(5_000);

fn plenty_free(_: &Path) -> io::Result<u64> {
    Ok(PLENTY_FREE.load(Ordering::SeqCst))
}

#[test]
fn a_raised_block_stops_the_recording_at_once() {
    let (_dir, p) = tmp_wav();
    let (src, _) = FakeSource::new(FakeConfig::default());
    let h = spawn_recorder_with(
        Box::new(src),
        RecorderOptions {
            free_bytes: plenty_free,
            // Only the check the new threshold asks for can stop it in time.
            disk_check_interval: Duration::from_secs(60),
            ..RecorderOptions::default()
        },
    );
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    expect_live(&h);
    h.send(RecorderCommand::SetBlock {
        block_bytes: 10_000,
    });
    let RecorderEvent::DiskBlocked { duration_ms } = recv(&h) else {
        panic!("expected DiskBlocked")
    };
    assert_eq!(wav_ms(&p), duration_ms);
}

static FAILING_PROBES: AtomicUsize = AtomicUsize::new(0);

fn failing_free(_: &Path) -> io::Result<u64> {
    FAILING_PROBES.fetch_add(1, Ordering::SeqCst);
    Err(io::Error::other("probe failed"))
}

#[test]
fn disk_probe_error_does_not_stop() {
    let (_dir, p) = tmp_wav();
    let (src, _) = FakeSource::new(FakeConfig::default());
    let h = spawn_recorder_with(
        Box::new(src),
        RecorderOptions {
            free_bytes: failing_free,
            disk_check_interval: Duration::from_millis(20),
            ..RecorderOptions::default()
        },
    );
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    expect_live(&h);
    assert_eq!(
        h.events().recv_timeout(Duration::from_millis(400)),
        Err(RecvTimeoutError::Timeout),
        "a probe error must not stop the recording"
    );
    assert!(
        FAILING_PROBES.load(Ordering::SeqCst) > 0,
        "probe was called"
    );
    h.send(RecorderCommand::Stop);
    let RecorderEvent::Stopped { duration_ms } = recv(&h) else {
        panic!("expected Stopped")
    };
    assert!(duration_ms >= 300, "{duration_ms}");
    assert_eq!(wav_ms(&p), duration_ms);
}

#[test]
fn stop_before_any_data_deletes_wav() {
    let (_dir, p) = tmp_wav();
    let (src, _) = FakeSource::new(FakeConfig {
        never_data: true,
        ..FakeConfig::default()
    });
    let h = spawn_recorder(Box::new(src));
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    std::thread::sleep(Duration::from_millis(100));
    h.send(RecorderCommand::Stop);
    assert_eq!(recv(&h), RecorderEvent::Stopped { duration_ms: 0 });
    assert!(!p.exists(), "a WAV with no audio must be deleted");
}

#[test]
fn start_without_prepare_reports_not_prepared() {
    let (_dir, p) = tmp_wav();
    let (src, _) = FakeSource::new(FakeConfig::default());
    let h = spawn_recorder(Box::new(src));
    h.send(start_cmd(&p, LONG));
    assert_eq!(recv(&h), RecorderEvent::Error(AudioError::NotPrepared));
    assert!(!p.exists());
}

#[test]
fn dropping_handle_finishes_recording() {
    let (_dir, p) = tmp_wav();
    let (src, _) = FakeSource::new(FakeConfig::default());
    let h = spawn_recorder(Box::new(src));
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    expect_live(&h);
    std::thread::sleep(Duration::from_millis(300));
    drop(h);
    // Drop joins the recorder thread, so the header is final: the claimed data size
    // matches the file.
    let (offset, len) = pcm_data_range(&p).unwrap();
    assert_eq!(offset + len, std::fs::metadata(&p).unwrap().len());
    assert!(wav_ms(&p) >= 200);
}

#[test]
fn read_error_mid_recording_keeps_wav_with_duration() {
    let (_dir, p) = tmp_wav();
    let (src, _) = FakeSource::new(FakeConfig {
        err_after_reads: Some(20),
        ..FakeConfig::default()
    });
    let h = spawn_recorder(Box::new(src));
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    expect_live(&h);
    let RecorderEvent::Interrupted { duration_ms, error } = recv(&h) else {
        panic!("expected Interrupted")
    };
    assert_eq!(error, READ_ERROR);
    assert!(duration_ms > 0);
    assert_eq!(wav_ms(&p), duration_ms);
    // The client is presumed dead: a new Prepare is required.
    let (_dir2, p2) = tmp_wav();
    h.send(start_cmd(&p2, LONG));
    assert_eq!(recv(&h), RecorderEvent::Error(AudioError::NotPrepared));
}

#[test]
fn prepare_emits_prepared() {
    let (src, opens) = FakeSource::new(FakeConfig::default());
    let h = spawn_recorder(Box::new(src));
    send_prepare(&h);
    expect_prepared(&h);
    assert_eq!(opens.load(Ordering::SeqCst), 1);
}

#[test]
fn failed_prepare_emits_error() {
    let (src, _) = FakeSource::new(FakeConfig {
        fail_open_from: Some(1),
        ..FakeConfig::default()
    });
    let h = spawn_recorder(Box::new(src));
    send_prepare(&h);
    assert_eq!(recv(&h), RecorderEvent::Error(AudioError::DeviceNotFound));
}

#[test]
fn prepare_during_recording_is_deferred_until_it_ends() {
    let (_dir, p) = tmp_wav();
    let (src, opens) = FakeSource::new(FakeConfig::default());
    let h = spawn_recorder(Box::new(src));
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    expect_live(&h);
    send_prepare(&h);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        opens.load(Ordering::SeqCst),
        1,
        "not applied while recording"
    );
    h.send(RecorderCommand::Stop);
    let RecorderEvent::Stopped { duration_ms } = recv(&h) else {
        panic!("expected Stopped first")
    };
    assert_eq!(wav_ms(&p), duration_ms);
    expect_prepared(&h);
    assert_eq!(opens.load(Ordering::SeqCst), 2);
}

#[test]
fn device_lost_requires_new_prepare() {
    let (_dir, p) = tmp_wav();
    let (src, _) = FakeSource::new(FakeConfig {
        lose_after_reads: Some(5),
        ..FakeConfig::default()
    });
    let h = spawn_recorder(Box::new(src));
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    expect_live(&h);
    assert!(matches!(recv(&h), RecorderEvent::DeviceLost { .. }));
    let (_dir2, p2) = tmp_wav();
    h.send(start_cmd(&p2, LONG));
    assert_eq!(recv(&h), RecorderEvent::Error(AudioError::NotPrepared));
    assert!(!p2.exists());
}

#[test]
fn watchdog_reopen_failure_reports_error_and_deletes_wav() {
    let (_dir, p) = tmp_wav();
    let (src, opens) = FakeSource::new(FakeConfig {
        never_data: true,
        fail_open_from: Some(2),
        ..FakeConfig::default()
    });
    let h = spawn_recorder_with(Box::new(src), short_watchdog());
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    assert_eq!(recv(&h), RecorderEvent::Error(AudioError::DeviceNotFound));
    assert_eq!(opens.load(Ordering::SeqCst), 2);
    assert!(!p.exists(), "empty WAV must be deleted");
    let (_dir2, p2) = tmp_wav();
    h.send(start_cmd(&p2, LONG));
    assert_eq!(recv(&h), RecorderEvent::Error(AudioError::NotPrepared));
}

fn gated() -> (FakeSource, crossbeam_channel::Sender<Token>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let (src, _) = FakeSource::new(FakeConfig {
        gate: Some(rx),
        ..FakeConfig::default()
    });
    (src, tx)
}

#[test]
fn sub_millisecond_recording_is_deleted() {
    let (_dir, p) = tmp_wav();
    let (src, tokens) = gated();
    let h = spawn_recorder(Box::new(src));
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    // 20 frames at 44.1 kHz become about 7 samples at 16 kHz: under 1 ms.
    tokens.send(Token::Data(20)).unwrap();
    expect_live(&h);
    h.send(RecorderCommand::Stop);
    tokens.send(Token::Empty).unwrap(); // releases the pending pump read
    tokens.send(Token::Empty).unwrap(); // the final drain
    assert_eq!(recv(&h), RecorderEvent::Stopped { duration_ms: 0 });
    assert!(!p.exists(), "duration 0 means no WAV is kept");
}

#[test]
fn device_lost_during_final_drain_stops_and_requires_prepare() {
    let (_dir, p) = tmp_wav();
    let (src, tokens) = gated();
    let h = spawn_recorder(Box::new(src));
    prepare(&h);
    h.send(start_cmd(&p, LONG));
    tokens.send(Token::Data(44_100)).unwrap();
    expect_live(&h);
    h.send(RecorderCommand::Stop);
    tokens.send(Token::Data(441)).unwrap(); // the pending pump read
    tokens.send(Token::Lost).unwrap(); // the final drain
    let RecorderEvent::Stopped { duration_ms } = recv(&h) else {
        panic!("expected Stopped")
    };
    assert!(duration_ms >= 1000, "{duration_ms}");
    assert_eq!(wav_ms(&p), duration_ms);
    let (_dir2, p2) = tmp_wav();
    h.send(start_cmd(&p2, LONG));
    assert_eq!(recv(&h), RecorderEvent::Error(AudioError::NotPrepared));
}

/// Real hardware, prepare only: enumerates, opens the first active capture device by id
/// and drops it. It never starts a stream, so nothing is recorded.
#[test]
#[ignore = "needs a real capture device"]
fn wasapi_source_prepare_only_smoke() {
    use scribehook_core::audio::capture::WasapiSource;
    let devices = scribehook_core::audio::list_input_devices().unwrap();
    let id = devices.first().expect("a capture device").id.clone();
    std::thread::spawn(move || {
        assert!(wasapi::initialize_mta().is_ok());
        {
            let mut src = WasapiSource::new();
            src.open(&id).unwrap();
        }
        // SAFETY: balances `initialize_mta` above on this thread; the source and all its
        // COM objects were dropped at the end of the block.
        unsafe { wasapi::deinitialize() };
    })
    .join()
    .unwrap();
}
