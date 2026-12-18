use std::process::ExitCode;

use anyhow::{Result, bail};
use scribehook_core::audio::{list_input_devices, merge_known};
use scribehook_core::settings::MicGroup;

use super::group_label;
use crate::ctx::Ctx;

pub fn list(ctx: &Ctx) -> Result<ExitCode> {
    let connected = list_input_devices().map_err(|e| anyhow::anyhow!("enumeration failed: {e}"))?;
    let mut s = ctx.load()?;
    merge_known(&mut s.microphones, &connected);
    ctx.save(&s)?;
    for (i, m) in s.microphones.iter().enumerate() {
        let state = if connected.iter().any(|d| d.id == m.id) {
            "connected"
        } else {
            "absent"
        };
        println!("{i}\t{}\t{state}\t{}", group_label(m.group), m.last_name);
    }
    Ok(ExitCode::SUCCESS)
}

pub fn prefer(ctx: &Ctx, index: usize) -> Result<ExitCode> {
    let mut s = ctx.load()?;
    let Some(m) = s.microphones.get_mut(index) else {
        bail!("no device with index {index}; run `devices` first");
    };
    m.group = MicGroup::Preferred;
    ctx.save(&s)?;
    println!("device {index} is now preferred");
    Ok(ExitCode::SUCCESS)
}
