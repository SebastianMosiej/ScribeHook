//! `scribehook-dev`: a developer CLI for manual end-to-end checks of the core library.
//!
//! It prints codes and ids only, never transcript text, secrets or full webhook URLs.
//! Secret values are read from stdin, never from the command line.

mod record;
mod run;

use std::io::{BufRead, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::builder::PossibleValuesParser;
use clap::{Parser, Subcommand};
use scribehook_core::audio::{list_input_devices, merge_known};
use scribehook_core::destination::{Destination, DestinationId, DestinationKind};
use scribehook_core::logging::{init_logging, mask_url};
use scribehook_core::paths::{RealFsProbe, archive_dir_in, log_dir_in, work_dir_in};
use scribehook_core::payload::test_payload;
use scribehook_core::retention::expired_archive_entries;
use scribehook_core::secrets::{KeyringStore, SecretKey, SecretStore};
use scribehook_core::settings::{self, MicGroup, Settings};
use scribehook_core::sink::{SettingsSinkResolver, SinkResolver};
use scribehook_core::validate::{has_errors, validate};

#[derive(Parser)]
#[command(name = "scribehook-dev", version, about)]
struct Cli {
    /// Data root holding settings.json, jobs, archive and logs
    /// (default: the per-user ScribeHook data directory).
    #[arg(long, global = true, value_name = "DIR")]
    data_root: Option<PathBuf>,

    /// Credential Manager service name. Use a throwaway name to test secrets safely.
    #[arg(long, global = true, default_value = "ScribeHook", value_name = "NAME")]
    secret_service: String,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List capture devices and remember them in settings.
    Devices {
        #[command(subcommand)]
        action: Option<DevicesAction>,
    },
    /// Store a secret in Credential Manager (the value is read from stdin).
    Secret {
        #[command(subcommand)]
        action: SecretAction,
    },
    /// Manage webhook destinations.
    Destinations {
        #[command(subcommand)]
        action: DestinationsAction,
    },
    /// Print settings problems; exit non-zero if any blocks recording.
    Validate,
    /// Record from the preferred microphone and queue the note.
    Record { seconds: u64 },
    /// Process the queue until it is idle (resume, transcribe, deliver).
    Run,
    /// Delete archive entries beyond the retention limits.
    ArchiveCleanup,
}

#[derive(Subcommand)]
enum DevicesAction {
    /// Mark the device with this index (as printed by `devices`) as preferred.
    Prefer { index: usize },
}

/// The secret names accepted by `secret set`; THE table mapping them to [`SecretKey`].
#[derive(Subcommand)]
enum SecretAction {
    /// Read the value from stdin; an empty value deletes the secret.
    Set {
        #[command(subcommand)]
        which: SecretName,
    },
}

#[derive(Subcommand)]
enum SecretName {
    ElevenlabsApiKey,
    DestinationUrl { id: DestinationId },
    DestinationSecret { id: DestinationId },
}

impl SecretName {
    fn key(self) -> SecretKey {
        match self {
            SecretName::ElevenlabsApiKey => SecretKey::ElevenLabsApiKey,
            SecretName::DestinationUrl { id } => SecretKey::DestinationUrl(id),
            SecretName::DestinationSecret { id } => SecretKey::DestinationSecret(id),
        }
    }
}

#[derive(Subcommand)]
enum DestinationsAction {
    List,
    /// Add a destination from a kind's preset.
    Add {
        #[arg(value_parser = kind_parser())]
        kind: String,
        id: DestinationId,
        name: String,
    },
    /// Make a destination the active one (applies to newly recorded notes).
    Use {
        id: DestinationId,
    },
    /// Send a test payload ("test": true) to a destination.
    Test {
        id: DestinationId,
    },
}

fn kind_parser() -> PossibleValuesParser {
    PossibleValuesParser::new(DestinationKind::ALL.map(DestinationKind::as_str))
}

/// Everything derived from `--data-root`.
pub struct Ctx {
    pub root: PathBuf,
    pub settings_path: PathBuf,
    pub secrets: Arc<KeyringStore>,
}

impl Ctx {
    fn new(cli: &Cli) -> Self {
        let root = cli.data_root.clone().unwrap_or_else(settings::data_root);
        Self {
            settings_path: root.join(settings::SETTINGS_FILE),
            root,
            secrets: Arc::new(KeyringStore::with_service(&cli.secret_service)),
        }
    }

    /// Settings as stored; the form to save back.
    pub fn load(&self) -> Result<Settings> {
        let (s, backup) =
            settings::load_or_recover(&self.settings_path).context("cannot read settings")?;
        if let Some(b) = backup {
            println!("settings file was corrupt; kept as {}", b.display());
        }
        Ok(s)
    }

    pub fn save(&self, s: &Settings) -> Result<()> {
        settings::save(&self.settings_path, s).context("cannot save settings")
    }

    /// Settings with the work and archive directories resolved under `--data-root`, so
    /// nothing outside it is touched. Never save this form.
    pub fn effective(&self, s: &Settings) -> Settings {
        let mut e = s.clone();
        e.work_dir.get_or_insert_with(|| work_dir_in(&self.root));
        e.archive
            .dir
            .get_or_insert_with(|| archive_dir_in(&self.root));
        e
    }
}

fn group_label(g: MicGroup) -> &'static str {
    match g {
        MicGroup::Preferred => "preferred",
        MicGroup::Neutral => "neutral",
        MicGroup::Blocked => "blocked",
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let ctx = Ctx::new(&cli);
    let _log_guard = init_logging(&log_dir_in(&ctx.root));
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
        Command::Devices { action: None } => devices(ctx),
        Command::Devices {
            action: Some(DevicesAction::Prefer { index }),
        } => prefer(ctx, index),
        Command::Secret {
            action: SecretAction::Set { which },
        } => secret_set(ctx, which.key()),
        Command::Destinations { action } => destinations(ctx, action).await,
        Command::Validate => validate_cmd(ctx),
        Command::Record { seconds } => record::record(ctx, seconds),
        Command::Run => run::run(ctx).await,
        Command::ArchiveCleanup => archive_cleanup(ctx),
    }
}

fn devices(ctx: &Ctx) -> Result<ExitCode> {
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

fn prefer(ctx: &Ctx, index: usize) -> Result<ExitCode> {
    let mut s = ctx.load()?;
    let Some(m) = s.microphones.get_mut(index) else {
        bail!("no device with index {index}; run `devices` first");
    };
    m.group = MicGroup::Preferred;
    println!("device {index} is now preferred");
    ctx.save(&s)?;
    Ok(ExitCode::SUCCESS)
}

fn secret_set(ctx: &Ctx, key: SecretKey) -> Result<ExitCode> {
    let value = if std::io::stdin().is_terminal() {
        rpassword::prompt_password("Value (hidden): ")?
    } else {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        line.trim_end_matches(['\r', '\n']).to_owned()
    };
    ctx.secrets
        .set(&key, &value)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    println!(
        "{} {}",
        key.account(),
        if value.is_empty() {
            "deleted"
        } else {
            "stored"
        }
    );
    Ok(ExitCode::SUCCESS)
}

async fn destinations(ctx: &Ctx, action: DestinationsAction) -> Result<ExitCode> {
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
            println!("added {id}; set its URL with `secret set destination-url {id}`");
        }
        DestinationsAction::Use { id } => {
            if !s.destinations.iter().any(|d| d.id == id) {
                bail!("no destination {id}");
            }
            s.active_destination = id.clone();
            ctx.save(&s)?;
            println!("active destination: {id}");
        }
        DestinationsAction::Test { id } => return test_destination(ctx, &s, &id).await,
    }
    Ok(ExitCode::SUCCESS)
}

async fn test_destination(ctx: &Ctx, s: &Settings, id: &DestinationId) -> Result<ExitCode> {
    if !s.destinations.iter().any(|d| &d.id == id) {
        bail!("no destination {id}");
    }
    let url = ctx
        .secrets
        .get(&SecretKey::DestinationUrl(id.clone()))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    println!(
        "sending test payload to {}",
        url.as_deref().map_or("<no url>".to_owned(), mask_url)
    );
    let resolver = SettingsSinkResolver::new(ctx.settings_path.clone(), ctx.secrets.clone());
    let payload = test_payload(&s.source, chrono::Local::now().fixed_offset());
    let result = match resolver.sink_for(id).await {
        Ok(sink) => sink.deliver(&payload).await,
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

fn validate_cmd(ctx: &Ctx) -> Result<ExitCode> {
    let s = ctx.effective(&ctx.load()?);
    for dir in [&s.work_dir, &s.archive.dir].into_iter().flatten() {
        // `validate` expects existing directories (a missing one reads as unwritable).
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let problems = validate(&s, ctx.secrets.as_ref(), &RealFsProbe);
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

fn archive_cleanup(ctx: &Ctx) -> Result<ExitCode> {
    let s = ctx.effective(&ctx.load()?);
    let root: &Path = &s.archive.effective_dir();
    let entries = if root.is_dir() {
        scribehook_core::archive::list_entries(root).context("cannot list archive")?
    } else {
        Vec::new()
    };
    let expired = expired_archive_entries(
        &entries,
        chrono::Utc::now(),
        s.archive.max_days,
        s.archive.max_entries,
    );
    scribehook_core::archive::delete_entries(&expired).context("cannot delete entries")?;
    println!(
        "deleted {} of {} archive entries",
        expired.len(),
        entries.len()
    );
    Ok(ExitCode::SUCCESS)
}
