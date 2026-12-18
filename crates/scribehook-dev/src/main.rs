//! `scribehook-dev`: a developer CLI for manual end-to-end checks of the core library.
//!
//! It prints codes and ids only, never transcript text, secrets or full webhook URLs.
//! Secret values are read from stdin, never from the command line.

mod cli;
mod commands;
mod ctx;
mod record;
mod run;

use std::process::ExitCode;

use anyhow::Result;
use clap::Parser;
use scribehook_core::logging::init_logging;
use scribehook_core::paths::log_dir_in;
use scribehook_core::settings;

use cli::{Cli, Command, DevicesAction};
use ctx::Ctx;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let root = cli.data_root.unwrap_or_else(settings::data_root);
    let ctx = Ctx::new(root, &cli.secret_service);
    let _log_guard = match init_logging(&log_dir_in(&ctx.root)) {
        Ok(g) => Some(g),
        Err(e) => {
            eprintln!("warning: file logging is off: {e}");
            None
        }
    };
    match dispatch(&ctx, cli.command).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn dispatch(ctx: &Ctx, command: Command) -> Result<ExitCode> {
    match command {
        Command::Devices { action: None } => commands::devices::list(ctx),
        Command::Devices {
            action: Some(DevicesAction::Prefer { index }),
        } => commands::devices::prefer(ctx, index),
        Command::Secret { action } => commands::secret::run(ctx, action),
        Command::Destinations { action } => commands::destinations::run(ctx, action).await,
        Command::Validate => commands::validate::run(ctx),
        Command::Record { seconds } => record::record(ctx, seconds),
        Command::Run { retry_failed } => run::run(ctx, retry_failed).await,
        Command::ArchiveCleanup => commands::archive::cleanup(ctx),
    }
}
