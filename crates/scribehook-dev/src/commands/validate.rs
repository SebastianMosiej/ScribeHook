use std::process::ExitCode;

use anyhow::{Context, Result};
use scribehook_core::paths::RealFsProbe;
use scribehook_core::validate::{has_errors, validate as validate_settings};

use crate::ctx::Ctx;

pub fn run(ctx: &Ctx) -> Result<ExitCode> {
    ctx.announce_service();
    let s = ctx.effective(&ctx.load()?);
    for dir in [s.effective_work_dir(), s.archive.effective_dir()] {
        // `validate` expects existing directories (a missing one reads as unwritable).
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let problems = validate_settings(&s, ctx.secrets.as_ref(), &RealFsProbe);
    for p in &problems {
        println!("{:?}\t{p:?}", p.severity());
    }
    if problems.is_empty() {
        println!("ok");
    }
    Ok(if has_errors(&problems) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
