//! Privacy-safe logging: daily rolling English log files, no ANSI, no secrets.
//!
//! Callers log only codes, ids and hosts. Dependencies log URLs and device names at
//! `debug` and `trace`, so the default filter keeps them at `warn`.

use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;

use crate::retention::LOG_RETENTION_DAYS;

/// Filter used when `RUST_LOG` is unset: our crates at `info`, everything else at `warn`,
/// and the WASAPI crate off (it logs device names).
pub const DEFAULT_FILTER: &str = "warn,scribehook_core=info,scribehook_dev=info,wasapi=off";

const LOG_FILE_PREFIX: &str = "scribehook";
const LOG_FILE_SUFFIX: &str = "log";

/// Starts logging into daily rolling files in `dir`, keeping [`LOG_RETENTION_DAYS`] files.
///
/// `RUST_LOG` overrides [`DEFAULT_FILTER`]. That is for debugging only and is unsafe for
/// secrets: at `debug` and `trace`, dependencies log URLs and device names.
///
/// Keep the returned guard alive until exit; dropping it flushes the log. A second call in
/// the same process leaves the first subscriber in place.
pub fn init_logging(dir: &Path) -> WorkerGuard {
    // Best effort: the appender below reports an unusable directory.
    let _ = std::fs::create_dir_all(dir);
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(LOG_FILE_PREFIX)
        .filename_suffix(LOG_FILE_SUFFIX)
        .max_log_files(LOG_RETENTION_DAYS as usize)
        .build(dir);
    let (writer, guard) = match appender {
        Ok(a) => tracing_appender::non_blocking(a),
        // Logging must never stop the app; fall back to discarding.
        Err(_) => tracing_appender::non_blocking(std::io::sink()),
    };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));
    // `try_init` fails only when a subscriber is already installed.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .try_init();
    guard
}

/// Scheme, host and port of `url` plus `/…`, so a webhook URL (which embeds a token) is
/// safe to log: `https://hook.example.com/abc?x=1` becomes `https://hook.example.com/…`.
/// Unparsable input yields `<invalid url>`.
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

const INVALID_URL: &str = "<invalid url>";
