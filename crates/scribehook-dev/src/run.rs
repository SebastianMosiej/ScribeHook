//! `run`: resume the queue, process it until idle, wait for retries.

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use scribehook_core::clock::{Clock, SystemClock};
use scribehook_core::http_client::HttpContext;
use scribehook_core::jobs::store::JobStore;
use scribehook_core::pipeline::{Worker, WorkerDeps, WorkerEvent};
use scribehook_core::secrets::{SecretKey, SecretStore};
use scribehook_core::sink::SecretSinkResolver;
use scribehook_core::transcribe::build_transcriber;
use tokio::sync::Notify;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::ctx::{Ctx, secret_err};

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

pub async fn run(ctx: &Ctx, retry_failed: bool) -> Result<ExitCode> {
    ctx.announce_service();
    let s = ctx.effective(&ctx.load()?);
    let api_key = ctx
        .secrets
        .get(&SecretKey::ApiKey(s.transcription.provider))
        .map_err(secret_err)?
        .unwrap_or_default();
    if api_key.is_empty() {
        println!("warning: no transcription API key stored; transcription will fail");
    }
    let work_dir = s.effective_work_dir();
    let (events, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let http = HttpContext::new(clock.clone());
    let deps = WorkerDeps {
        // Refused while the app (or another run) uses the folder.
        store: JobStore::open_locked(&work_dir)?,
        transcriber: build_transcriber(&s.transcription, ctx.secrets.as_ref(), &http),
        sinks: Arc::new(SecretSinkResolver::new(ctx.secrets.clone(), http)),
        settings: Arc::new(s.clone()),
        clock,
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
    let unreadable = worker.summary().unreadable;
    if unreadable > 0 {
        println!("{unreadable} job folders could not be read; left on disk");
    }
    worker.retry_archives(true);
    // A settings fix (key, URL) is the usual reason for a Config failure: try those again,
    // once each (`--retry-failed` retries every failed job).
    let requeued = worker.requeue_config_failures_at_start()?;
    if requeued > 0 {
        println!("requeued {requeued} configuration failures");
    }
    if retry_failed {
        println!("requeued {} failed jobs", worker.retry_failed(None)?);
    }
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
    let s = worker.summary();
    println!("pending={} failed={}", s.pending, s.failed);
    Ok(if s.failed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
