//! Persistent user settings: model, defaults, migrations and atomic storage.

use crate::destination::{Destination, DestinationId, DestinationKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("settings I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("settings JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    #[default]
    Khz16,
    Khz24,
    Khz48,
}

impl Quality {
    pub fn sample_rate(self) -> u32 {
        match self {
            Quality::Khz16 => 16_000,
            Quality::Khz24 => 24_000,
            Quality::Khz48 => 48_000,
        }
    }

    /// Bytes of 16-bit mono PCM per minute of audio.
    pub fn bytes_per_min(self) -> u64 {
        u64::from(self.sample_rate()) * 2 * 60
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MicGroup {
    Preferred,
    Neutral,
    Blocked,
}

/// Order of `Preferred` entries in `Settings::microphones` is their priority.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct MicEntry {
    pub id: String,
    pub last_name: String,
    pub group: MicGroup,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BlockMode {
    Fixed { bytes: u64 },
    FromLimit,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct DiskSettings {
    pub warn_bytes: u64,
    pub block: BlockMode,
}

impl Default for DiskSettings {
    fn default() -> Self {
        Self {
            warn_bytes: 2_000_000_000,
            block: BlockMode::Fixed { bytes: 500_000_000 },
        }
    }
}

/// `max_days` / `max_entries`: 0 means no limit.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct ArchiveSettings {
    pub enabled: bool,
    pub dir: Option<PathBuf>,
    pub max_days: u32,
    pub max_entries: u32,
}

impl Default for ArchiveSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            dir: None,
            max_days: 30,
            max_entries: 500,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiLanguage {
    System,
    Pl,
    #[default]
    En,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct WindowPlacement {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub monitor: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub schema_version: u32,
    pub hotkey: String,
    pub microphones: Vec<MicEntry>,
    pub transcription_language: String,
    pub model_id: String,
    pub source: String,
    pub tag_audio_events: bool,
    pub quality: Quality,
    pub max_recording_min: u32,
    pub work_dir: Option<PathBuf>,
    pub archive: ArchiveSettings,
    pub disk: DiskSettings,
    pub failed_reminder_days: u32,
    pub autostart: bool,
    pub start_minimized: bool,
    pub close_to_tray: bool,
    pub notify_on_success: bool,
    pub ui_language: UiLanguage,
    pub windows: BTreeMap<String, WindowPlacement>,
    #[serde(default = "default_destinations")]
    pub destinations: Vec<Destination>,
    #[serde(default = "DestinationId::default_id")]
    pub active_destination: DestinationId,
}

fn default_destinations() -> Vec<Destination> {
    vec![Destination::from_preset(
        DestinationId::default_id(),
        DestinationKind::Generic,
        "Default",
    )]
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: 1,
            hotkey: "Ctrl+Alt+R".into(),
            microphones: Vec::new(),
            transcription_language: "pl".into(),
            model_id: "scribe_v1".into(),
            source: "windows-scribehook".into(),
            tag_audio_events: false,
            quality: Quality::default(),
            max_recording_min: 30,
            work_dir: None,
            archive: ArchiveSettings::default(),
            disk: DiskSettings::default(),
            failed_reminder_days: 7,
            autostart: false,
            start_minimized: true,
            close_to_tray: true,
            notify_on_success: false,
            ui_language: UiLanguage::default(),
            windows: BTreeMap::new(),
            destinations: default_destinations(),
            active_destination: DestinationId::default_id(),
        }
    }
}

/// Upgrades older settings documents to the current schema (v1 is the identity).
fn migrate(value: serde_json::Value) -> serde_json::Value {
    value
}

/// Loads settings strictly. A missing, empty or whitespace-only file yields
/// defaults; invalid JSON is an error (see [`load_or_recover`]).
pub fn load(path: &Path) -> Result<Settings, SettingsError> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(e) => return Err(e.into()),
    };
    if text.trim().is_empty() {
        return Ok(Settings::default());
    }
    let value = migrate(serde_json::from_str(&text)?);
    Ok(serde_json::from_value(value)?)
}

/// Like [`load`], but on a JSON error renames the bad file to
/// `<file name>.corrupt-<YYYYMMDD-HHMMSS>` (UTC, same directory, never deleted)
/// and returns defaults plus the backup path.
pub fn load_or_recover(path: &Path) -> Result<(Settings, Option<PathBuf>), SettingsError> {
    match load(path) {
        Ok(s) => Ok((s, None)),
        Err(SettingsError::Json(_)) => {
            let mut name = path.file_name().unwrap_or_default().to_owned();
            name.push(format!(".corrupt-{}", utc_stamp()));
            let backup = path.with_file_name(name);
            std::fs::rename(path, &backup)?;
            Ok((Settings::default(), Some(backup)))
        }
        Err(e) => Err(e),
    }
}

/// Current UTC time as `YYYYMMDD-HHMMSS`.
fn utc_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

/// Saves atomically and durably: writes and fsyncs `<path>.tmp`, then renames
/// over `path` (retrying transient `PermissionDenied`). The tmp file is removed
/// on failure.
pub fn save(path: &Path, s: &Settings) -> Result<(), SettingsError> {
    let json = serde_json::to_string_pretty(s)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let result = write_and_rename(&tmp, path, json.as_bytes());
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(result?)
}

fn write_and_rename(tmp: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::File::create(tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    let mut attempt = 1;
    loop {
        match std::fs::rename(tmp, path) {
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && attempt < 5 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

/// `%LOCALAPPDATA%\ScribeHook`, falling back to the temp dir if unset.
pub fn data_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ScribeHook")
}
