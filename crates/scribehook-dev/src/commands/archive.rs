use std::process::ExitCode;

use anyhow::{Context, Result};
use scribehook_core::archive::cleanup as archive_cleanup;

use crate::ctx::Ctx;

pub fn cleanup(ctx: &Ctx) -> Result<ExitCode> {
    let s = ctx.effective(&ctx.load()?);
    let deleted = archive_cleanup(
        &s.archive.effective_dir(),
        chrono::Utc::now(),
        s.archive.max_days,
        s.archive.max_entries,
    )
    .context("cannot clean up the archive")?;
    println!("deleted {deleted} archive entries");
    Ok(ExitCode::SUCCESS)
}
