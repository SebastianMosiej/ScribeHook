use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use scribehook_core::destination::{Destination, DestinationId, DestinationKind};
use scribehook_core::logging::mask_url;
use scribehook_core::secrets::{SecretKey, SecretStore};
use scribehook_core::settings::Settings;
use scribehook_core::sink::{SettingsSinkResolver, SinkResolver, send_test};

use crate::cli::DestinationsAction;
use crate::ctx::{Ctx, secret_err};

pub async fn run(ctx: &Ctx, action: DestinationsAction) -> Result<ExitCode> {
    let mut s = ctx.load()?;
    match action {
        DestinationsAction::List => {
            for d in &s.destinations {
                let mark = if d.id == s.active_destination {
                    '*'
                } else {
                    ' '
                };
                println!("{mark} {}\t{}\t{}", d.id, d.kind.as_str(), d.name);
            }
        }
        DestinationsAction::Add { kind, id, name } => {
            if s.destinations.iter().any(|d| d.id == id) {
                bail!("destination {id} already exists");
            }
            let kind = kind.parse::<DestinationKind>().context("unknown kind")?;
            s.destinations
                .push(Destination::from_preset(id.clone(), kind, &name));
            ctx.save(&s)?;
            println!(
                "added {id}; set its URL with `secret set {} {id}`",
                SecretKey::DestinationUrl(id.clone()).name()
            );
        }
        DestinationsAction::Use { id } => {
            if !s.destinations.iter().any(|d| d.id == id) {
                bail!("no destination {id}");
            }
            s.active_destination = id.clone();
            ctx.save(&s)?;
            println!("active destination: {id}");
        }
        DestinationsAction::Test { id } => return test(ctx, &s, &id).await,
    }
    Ok(ExitCode::SUCCESS)
}

async fn test(ctx: &Ctx, s: &Settings, id: &DestinationId) -> Result<ExitCode> {
    if !s.destinations.iter().any(|d| &d.id == id) {
        bail!("no destination {id}");
    }
    ctx.announce_service();
    let url = ctx
        .secrets
        .get(&SecretKey::DestinationUrl(id.clone()))
        .map_err(secret_err)?;
    println!(
        "sending test payload to {}",
        url.as_deref().map_or("<no url>".to_owned(), mask_url)
    );
    let resolver = SettingsSinkResolver::new(
        ctx.settings_path.clone(),
        ctx.secrets.clone(),
        scribehook_core::http_client::HttpContext::system(),
    );
    let now = chrono::Local::now().fixed_offset();
    let result = match resolver.sink_for(id).await {
        Ok(sink) => send_test(&*sink, &s.source, now).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => {
            println!("delivered");
            Ok(ExitCode::SUCCESS)
        }
        Err(e) => {
            println!(
                "failed: class={:?} status={:?} detail={}",
                e.class, e.http_status, e.detail
            );
            Ok(ExitCode::FAILURE)
        }
    }
}
