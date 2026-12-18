//! `run`: resume the queue, process it until idle, wait for retries.

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, anyhow};
use scribehook_core::clock::SystemClock;
use scribehook_core::jobs::store::JobStore;
use scribehook_core::pipeline::{Worker, WorkerDeps, WorkerEvent};
use scribehook_core::secrets::{SecretKey, SecretStore};
use scribehook_core::sink::SettingsSinkResolver;
use scribehook_core::transcribe::elevenlabs::{ElevenLabs, ElevenLabsConfig};
use tokio::sync::Notify;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::Ctx;

/// Prints events as codes and ids only, never transcript text.
fn print_events(rx: &mut UnboundedReceiver<WorkerEvent>) {
    while let Ok(ev) = rx.try_recv() {
        match ev {
            WorkerEvent::Delivered { id } => println!("delivered {id}"),
            WorkerEvent::Retrying { id, at } => println!("retrying {id} at {at}"),
            WorkerEvent::Failed { id, class } => println!("failed {id} class={class:?}"),
            WorkerEvent::QueueChanged { pending, failed } => {
                println!("queue pending={pending} failed={failed}");
            }
            WorkerEvent::ArchiveError { id } => println!("archive-error {id}"),
        }
    }
}

pub async fn run(ctx: &Ctx) -> Result<ExitCode> {
    let s = ctx.effective(&ctx.load()?);
    let api_key = ctx
        .secrets
        .get(&SecretKey::ElevenLabsApiKey)
        .map_err(|e| anyhow!("{e}"))?
        .unwrap_or_default();
    if api_key.is_empty() {
        println!("warning: no ElevenLabs API key stored; transcription will fail");
    }
    let work_dir = s.work_dir.clone().unwrap_or_default();
    let (events, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let deps = WorkerDeps {
        store: JobStore::open(&work_dir)?,
        transcriber: Arc::new(ElevenLabs::new(ElevenLabsConfig::from_settings(
            &s, api_key,
        ))),
        sinks: Arc::new(SettingsSinkResolver::new(
            ctx.settings_path.clone(),
            ctx.secrets.clone(),
        )),
        source: s.source.clone(),
        archive_root: s.archive.root(),
        clock: Arc::new(SystemClock),
        events,
    };
    let mut worker = Worker::new(deps);

    let stop = Arc::new(AtomicBool::new(false));
    let wake = Arc::new(Notify::new());
    {
        let (stop, wake) = (stop.clone(), wake.clone());
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                stop.store(true, Ordering::SeqCst);
                wake.notify_one();
            }
        });
    }

    let queued = worker.resume()?;
    println!("resumed: {queued} queued");
    print_events(&mut rx);
    'outer: loop {
        while let Some(id) = worker.run_once().await {
            println!("processed {id}");
            print_events(&mut rx);
            if stop.load(Ordering::SeqCst) {
                break 'outer;
            }
        }
        let Some(due) = worker.next_due_at() else {
            println!("queue idle");
            break;
        };
        println!("waiting until {due}");
        let wait = (due - chrono::Utc::now()).to_std().unwrap_or_default();
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = wake.notified() => break,
        }
        if stop.load(Ordering::SeqCst) {
            break;
        }
    }
    if stop.load(Ordering::SeqCst) {
        println!("interrupted; unfinished jobs stay queued");
    }
    Ok(ExitCode::SUCCESS)
}
