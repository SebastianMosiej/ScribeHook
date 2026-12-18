//! Command-line grammar.

use std::path::PathBuf;

use clap::builder::PossibleValuesParser;
use clap::{Args, Parser, Subcommand};
use scribehook_core::destination::{DestinationId, DestinationKind};
use scribehook_core::secrets::{DEV_SERVICE, SecretKey, SecretNameError};
use scribehook_core::settings;

/// Folder name of the CLI's default data root, next to the app's.
pub const DEV_DATA_DIR: &str = "ScribeHook-dev";

#[derive(Parser)]
#[command(name = "scribehook-dev", version, about)]
pub struct Cli {
    /// Data root holding settings.json, jobs, archive and logs. The default is a
    /// development root (ScribeHook-dev in the per-user local app data folder), never the
    /// app's own.
    #[arg(long, global = true, value_name = "DIR")]
    pub data_root: Option<PathBuf>,

    /// Credential Manager service holding the secrets. The default is a development
    /// service; the real app's service is only used if you pass its name explicitly.
    #[arg(long, global = true, default_value = DEV_SERVICE, value_name = "NAME")]
    pub secret_service: String,

    #[command(subcommand)]
    pub command: Command,
}

impl Cli {
    /// `--data-root`, or the development root.
    pub fn root(&self) -> PathBuf {
        self.data_root
            .clone()
            .unwrap_or_else(|| settings::data_root_named(DEV_DATA_DIR))
    }
}

#[derive(Subcommand)]
pub enum Command {
    /// List capture devices and remember them in settings.
    Devices {
        #[command(subcommand)]
        action: Option<DevicesAction>,
    },
    /// Store or delete a secret in Credential Manager.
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
    Record {
        /// Recording length in seconds.
        seconds: u64,
    },
    /// Process the queue until it is idle (resume, transcribe, deliver).
    Run {
        /// Also retry every failed job (configuration failures are always retried).
        #[arg(long)]
        retry_failed: bool,
    },
    /// Delete archive entries beyond the retention limits.
    ArchiveCleanup,
}

#[derive(Subcommand)]
pub enum DevicesAction {
    /// Mark the device with this index (as printed by `devices`) as preferred.
    Prefer {
        /// Index in the first column of the `devices` listing.
        index: usize,
    },
}

#[derive(Subcommand)]
pub enum SecretAction {
    /// Store a secret; the value is read from stdin (hidden prompt on a terminal).
    Set(SecretArgs),
    /// Delete a secret.
    Delete(SecretArgs),
}

#[derive(Args)]
pub struct SecretArgs {
    /// Which secret.
    #[arg(value_parser = PossibleValuesParser::new(SecretKey::names()))]
    pub name: String,
    /// Destination id, for the destination secrets.
    pub id: Option<DestinationId>,
}

impl SecretArgs {
    pub fn key(&self) -> Result<SecretKey, SecretNameError> {
        SecretKey::from_name(&self.name, self.id.as_ref())
    }
}

#[derive(Subcommand)]
pub enum DestinationsAction {
    /// List destinations; the active one is marked with `*`.
    List,
    /// Add a destination from a kind's preset.
    Add {
        /// Platform preset.
        #[arg(value_parser = PossibleValuesParser::new(DestinationKind::ALL.map(DestinationKind::as_str)))]
        kind: String,
        /// Short id (lowercase letters, digits, `-`).
        id: DestinationId,
        /// Display name.
        name: String,
    },
    /// Make a destination the active one (applies to newly recorded notes).
    Use {
        /// Destination id.
        id: DestinationId,
    },
    /// Send a test payload ("test": true) to a destination.
    Test {
        /// Destination id.
        id: DestinationId,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn data_root_defaults_to_the_dev_root() {
        let cli = Cli::try_parse_from(["scribehook-dev", "validate"]).unwrap();
        assert_eq!(cli.root(), settings::data_root_named(DEV_DATA_DIR));
        assert_ne!(cli.root(), settings::data_root());
        let cli = Cli::try_parse_from(["scribehook-dev", "--data-root", "elsewhere", "validate"])
            .unwrap();
        assert_eq!(cli.root(), PathBuf::from("elsewhere"));
    }

    #[test]
    fn grammar_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn secret_args_map_to_keys() {
        let cli =
            Cli::try_parse_from(["scribehook-dev", "secret", "set", "destination-url", "abc"])
                .unwrap();
        let Command::Secret {
            action: SecretAction::Set(args),
        } = cli.command
        else {
            panic!("wrong command");
        };
        assert_eq!(
            args.key(),
            Ok(SecretKey::DestinationUrl("abc".parse().unwrap()))
        );
        assert_eq!(cli.secret_service, DEV_SERVICE);
    }

    #[test]
    fn destination_secret_without_id_is_rejected() {
        let cli = Cli::try_parse_from(["scribehook-dev", "secret", "delete", "destination-secret"])
            .unwrap();
        let Command::Secret {
            action: SecretAction::Delete(args),
        } = cli.command
        else {
            panic!("wrong command");
        };
        assert_eq!(args.key(), Err(SecretNameError::NeedsDestination));
    }
}
