//! `record`: record from the preferred microphone into a new queued job.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use crossbeam_channel::RecvTimeoutError;
use scribehook_core::audio::capture::WasapiSource;
use scribehook_core::audio::recorder::{RecorderCommand, RecorderEvent, spawn_recorder};
use scribehook_core::audio::{Selection, list_input_devices, select_device};
use scribehook_core::disk::{DiskStatus, block_threshold, evaluate, free_bytes};
use scribehook_core::jobs::complete_recording;
use scribehook_core::jobs::store::JobStore;

use crate::commands::group_label;
use crate::ctx::Ctx;

/// Exit code when no preferred microphone is connected.
const EXIT_NO_PREFERRED: u8 = 2;
/// How long to wait for the recorder to answer a `Prepare`.
const PREPARE_TIMEOUT: Duration = Duration::from_secs(15);
/// Polling step while the recording timer runs.
const POLL: Duration = Duration::from_millis(50);

pub fn record(ctx: &Ctx, seconds: u64) -> Result<ExitCode> {
    let s = ctx.effective(&ctx.load()?);
    let work_dir = s.effective_work_dir();
    std::fs::create_dir_all(&work_dir)?;

    let block = block_threshold(&s.disk.block, s.quality, s.recording_limit_min());
    let free = free_bytes(&work_dir)?;
    match evaluate(free, s.disk.warn_bytes, block) {
        DiskStatus::Block => bail!("not enough free disk space to record"),
        DiskStatus::Warn => println!("warning: free disk space is low"),
        DiskStatus::Ok => {}
    }

    let connected = list_input_devices().map_err(|e| anyhow!("enumeration failed: {e}"))?;
    let device = match select_device(&s.microphones, &connected) {
        Selection::Use(d) => d,
        Selection::NoPreferred {
            connected,
            same_name,
        } => {
            println!("no preferred microphone is connected; connected devices:");
            for (d, g) in &connected {
                println!("{}\t{}", group_label(*g), d.name);
            }
            if let Some(d) = same_name {
                println!(
                    "\"{}\" has the name of a preferred microphone; if it is the same device, prefer it",
                    d.name
                );
            }
            println!("mark one with `devices prefer <index>`");
            return Ok(ExitCode::from(EXIT_NO_PREFERRED));
        }
    };

    let handle = spawn_recorder(Box::new(WasapiSource::new()));
    handle.send(RecorderCommand::Prepare {
        device_id: device.id.clone(),
    });
    loop {
        match handle.events().recv_timeout(PREPARE_TIMEOUT) {
            Ok(RecorderEvent::Prepared { device_name }) => {
                println!("prepared {device_name}");
                break;
            }
            Ok(RecorderEvent::Error(e)) => bail!("prepare failed: {e}"),
            Ok(_) => {}
            Err(_) => bail!("the recorder did not answer"),
        }
    }

    // Refused while the app (or a run) uses the folder.
    let store = JobStore::open_locked(&work_dir)?;
    let job = store.create(
        chrono::Utc::now(),
        chrono::Local::now().fixed_offset(),
        s.quality,
        &device.name,
        &s.active_destination,
    )?;
    handle.send(RecorderCommand::Start {
        path: store.audio_path(job.id),
        quality: s.quality,
        max_duration: Duration::from_secs(u64::from(s.recording_limit_min()) * 60),
        block_bytes: block,
    });

    let started = Instant::now();
    let mut deadline: Option<Instant> = None;
    let mut stop_sent = false;
    let ended = loop {
        let event = match handle.events().recv_timeout(POLL) {
            Ok(RecorderEvent::Live { .. }) => {
                println!(
                    "live after {} ms; recording for {seconds} s",
                    started.elapsed().as_millis()
                );
                deadline = Some(Instant::now() + Duration::from_secs(seconds));
                None
            }
            Ok(RecorderEvent::Prepared { .. }) | Err(RecvTimeoutError::Timeout) => None,
            Ok(ending) => Some(ending),
            Err(RecvTimeoutError::Disconnected) => {
                bail!(
                    "the recorder stopped unexpectedly; job {} left for `run`",
                    job.id
                )
            }
        };
        if let Some(ending) = event {
            break ending;
        }
        if !stop_sent && deadline.is_some_and(|d| Instant::now() >= d) {
            handle.send(RecorderCommand::Stop);
            stop_sent = true;
        }
    };

    let id = job.id;
    match complete_recording(&store, job, &ended)
        .with_context(|| format!("could not finish job {id}; it is left for `run`"))?
    {
        Some(job) => {
            println!("{}: {} ms", ending_label(&ended), job.duration_ms);
            println!("job {}", job.id);
            Ok(ExitCode::SUCCESS)
        }
        None => match ended {
            RecorderEvent::Error(e) => bail!("recording failed: {e}"),
            other => bail!("{} with no audio; nothing was kept", ending_label(&other)),
        },
    }
}

/// Short label of a recorder ending, for the console.
fn ending_label(ended: &RecorderEvent) -> String {
    match ended {
        RecorderEvent::Stopped { .. } => "stopped".to_owned(),
        RecorderEvent::DeviceLost { .. } => "device-lost".to_owned(),
        RecorderEvent::LimitReached { .. } => "limit-reached".to_owned(),
        RecorderEvent::DiskBlocked { .. } => "disk-blocked".to_owned(),
        RecorderEvent::Interrupted { error, .. } => format!("interrupted ({error})"),
        RecorderEvent::Error(e) => format!("error ({e})"),
        RecorderEvent::Prepared { .. } | RecorderEvent::Live { .. } => "running".to_owned(),
    }
}
