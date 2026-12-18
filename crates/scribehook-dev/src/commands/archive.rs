use std::process::ExitCode;

use anyhow::{Context, Result};
use scribehook_core::archive::{delete_entries, list_entries};
use scribehook_core::retention::expired_archive_entries;

use crate::ctx::Ctx;

pub fn cleanup(ctx: &Ctx) -> Result<ExitCode> {
    let s = ctx.effective(&ctx.load()?);
    let entries = list_entries(&s.archive.effective_dir()).context("cannot list archive")?;
    let expired = expired_archive_entries(
        &entries,
        chrono::Utc::now(),
        s.archive.max_days,
        s.archive.max_entries,
    );
    delete_entries(&expired).context("cannot delete entries")?;
    println!(
        "deleted {} of {} archive entries",
        expired.len(),
        entries.len()
    );
    Ok(ExitCode::SUCCESS)
}
