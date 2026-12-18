//! Privacy-safe logging: daily rolling English log files, no ANSI, no secrets.
//!
//! Callers log only codes, ids and hosts. Dependencies log URLs and device names at
//! `debug` and `trace`, so the default filter keeps them at `warn`.

use std::io;
use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;

use crate::retention::LOG_RETENTION_DAYS;

/// What [`mask_url`] returns for input that is not a usable URL.
const INVALID_URL: &str = "<invalid url>";

/// Filter used when `RUST_LOG` is unset: every target starting with `scribehook` (the
/// core, the CLI and the app) at `info`, everything else at `warn`, and the WASAPI crate
/// off because it logs device names.
pub const DEFAULT_FILTER: &str = "warn,scribehook=info,wasapi=off";

const LOG_FILE_PREFIX: &str = "scribehook";
const LOG_FILE_SUFFIX: &str = "log";

/// Starts logging into daily rolling files in `dir`, keeping [`LOG_RETENTION_DAYS`] files.
///
/// `RUST_LOG` overrides [`DEFAULT_FILTER`]. That is for debugging only and is unsafe for
/// secrets: at `debug` and `trace`, dependencies log URLs and device names.
///
/// Keep the returned guard alive until exit; dropping it flushes the log. A second call in
/// the same process leaves the first subscriber in place.
///
/// # Errors
/// The directory cannot be created or used. Nothing is printed here: the caller decides
/// how to report it (and may continue without file logs).
pub fn init_logging(dir: &Path) -> io::Result<WorkerGuard> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| default_filter());
    init_logging_with(dir, filter)
}

/// The filter built from [`DEFAULT_FILTER`] only; `RUST_LOG` has no effect on it.
pub fn default_filter() -> EnvFilter {
    EnvFilter::new(DEFAULT_FILTER)
}

/// Like [`init_logging`] with an explicit `filter` (tests use it to ignore `RUST_LOG`).
pub fn init_logging_with(dir: &Path, filter: EnvFilter) -> io::Result<WorkerGuard> {
    std::fs::create_dir_all(dir)?;
    let keep = usize::try_from(LOG_RETENTION_DAYS).map_err(io::Error::other)?;
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(LOG_FILE_PREFIX)
        .filename_suffix(LOG_FILE_SUFFIX)
        .max_log_files(keep)
        .build(dir)
        .map_err(io::Error::other)?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    // `try_init` fails only when a subscriber is already installed; keep that one.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .try_init();
    Ok(guard)
}

/// Scheme, host and port of `url` plus `/…`, so a webhook URL (which embeds a token) is
/// safe to log: `https://hook.example.com/abc?x=1` becomes `https://hook.example.com/…`.
/// Userinfo, path, query and fragment are dropped. Unparsable input yields `<invalid url>`.
pub fn mask_url(url: &str) -> String {
    let Ok(parsed) = url::Url::parse(url) else {
        return INVALID_URL.to_owned();
    };
    let Some(host) = parsed.host_str() else {
        return INVALID_URL.to_owned();
    };
    let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    format!("{}://{host}{port}/…", parsed.scheme())
}
