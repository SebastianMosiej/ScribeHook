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

impl ArchiveSettings {
    /// The configured archive directory, or [`crate::paths::default_archive_dir`];
    /// independent of `enabled`.
    pub fn effective_dir(&self) -> PathBuf {
        self.dir
            .clone()
            .unwrap_or_else(crate::paths::default_archive_dir)
    }

    /// Where delivered notes are archived: `None` when archiving is off.
    pub fn root(&self) -> Option<PathBuf> {
        self.enabled.then(|| self.effective_dir())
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

/// The tabs of the main window; the last one shown is remembered.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MainTab {
    #[default]
    Status,
    Microphones,
    Transcription,
    Destinations,
    Storage,
    General,
}

/// A color theme of the app (§10.1). The palettes themselves are the app's.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ThemeId {
    DefaultLight,
    DefaultDark,
    GruvboxLight,
    GruvboxDark,
    TokyoNightDay,
    TokyoNightNight,
    EverforestLight,
    EverforestNight,
    NordPolarDay,
    NordPolarNight,
}

impl ThemeId {
    /// Every theme, light ones first.
    pub const ALL: [ThemeId; 10] = [
        ThemeId::DefaultLight,
        ThemeId::GruvboxLight,
        ThemeId::TokyoNightDay,
        ThemeId::EverforestLight,
        ThemeId::NordPolarDay,
        ThemeId::DefaultDark,
        ThemeId::GruvboxDark,
        ThemeId::TokyoNightNight,
        ThemeId::EverforestNight,
        ThemeId::NordPolarNight,
    ];

    /// A dark theme (light text on a dark background).
    pub fn is_dark(self) -> bool {
        matches!(
            self,
            ThemeId::DefaultDark
                | ThemeId::GruvboxDark
                | ThemeId::TokyoNightNight
                | ThemeId::EverforestNight
                | ThemeId::NordPolarNight
        )
    }
}

/// Which theme the app uses: always one, or one each for Windows' light and dark mode.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ThemeChoice {
    /// Always this theme.
    Fixed { theme: ThemeId },
    /// The pick for Windows' light mode and the pick for its dark mode.
    FollowSystem { light: ThemeId, dark: ThemeId },
}

impl Default for ThemeChoice {
    fn default() -> Self {
        ThemeChoice::FollowSystem {
            light: ThemeId::DefaultLight,
            dark: ThemeId::DefaultDark,
        }
    }
}

/// Reads the theme leniently: a theme this version does not know (written by a newer
/// one) gives the default instead of failing the whole settings file.
fn lenient_theme<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ThemeChoice, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// Key of the widget's placement in [`Settings::windows`].
pub const WIN_WIDGET: &str = "widget";
/// Key of the main window's placement in [`Settings::windows`].
pub const WIN_MAIN: &str = "main";
/// Key of the missing-microphone window's placement in [`Settings::windows`].
pub const WIN_MISSING_MIC: &str = "missing_mic";

/// A window's position and size in physical pixels, and the monitor it was on.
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
    /// Show a notice after a start in the tray (no window) that the app runs.
    pub notify_on_start: bool,
    pub ui_language: UiLanguage,
    /// Show microphones by the device part of their Windows name only (the text in
    /// brackets), e.g. "USB Audio Device" for "Microphone (USB Audio Device)".
    pub short_device_names: bool,
    /// The color theme.
    #[serde(deserialize_with = "lenient_theme")]
    pub theme: ThemeChoice,
    /// Window placements by key ([`WIN_WIDGET`], [`WIN_MAIN`], [`WIN_MISSING_MIC`]).
    pub windows: BTreeMap<String, WindowPlacement>,
    /// The main window's last tab.
    pub main_tab: MainTab,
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
            failed_reminder_days: crate::retention::FAILED_REMINDER_DAYS,
            autostart: false,
            start_minimized: true,
            close_to_tray: true,
            notify_on_success: false,
            notify_on_start: true,
            ui_language: UiLanguage::default(),
            short_device_names: false,
            theme: ThemeChoice::default(),
            windows: BTreeMap::new(),
            main_tab: MainTab::default(),
            destinations: default_destinations(),
            active_destination: DestinationId::default_id(),
        }
    }
}

impl Settings {
    /// The configured job directory, or [`crate::paths::default_work_dir`].
    pub fn effective_work_dir(&self) -> PathBuf {
        self.work_dir
            .clone()
            .unwrap_or_else(crate::paths::default_work_dir)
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

/// Saves atomically and durably (see `fs_atomic::write_atomic`).
pub fn save(path: &Path, s: &Settings) -> Result<(), SettingsError> {
    let json = serde_json::to_string_pretty(s)?;
    Ok(crate::fs_atomic::write_atomic(path, json.as_bytes())?)
}

/// File name of the settings file inside [`data_root`].
pub const SETTINGS_FILE: &str = "settings.json";

/// Path of the settings file. The CLI and the GUI use this; no caller spells the name.
pub fn settings_path() -> PathBuf {
    data_root().join(SETTINGS_FILE)
}

/// Folder name of the app's data root.
pub const APP_DIR_NAME: &str = "ScribeHook";

/// The app's data root, `%LOCALAPPDATA%\ScribeHook` (see [`data_root_named`]).
pub fn data_root() -> PathBuf {
    data_root_named(APP_DIR_NAME)
}

/// `%LOCALAPPDATA%\<name>`, falling back to the temp dir if `LOCALAPPDATA` is unset or
/// empty. Tools that must not touch the app's data pass their own `name`.
pub fn data_root_named(name: &str) -> PathBuf {
    data_root_from(std::env::var_os("LOCALAPPDATA").as_deref(), name)
}

/// [`data_root_named`] for a given `LOCALAPPDATA` value; an empty value counts as unset
/// (it would make the root a relative path).
fn data_root_from(local_app_data: Option<&std::ffi::OsStr>, name: &str) -> PathBuf {
    local_app_data
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn base_dir_comes_from_local_app_data() {
        let base = Path::new("C:\\base");
        assert_eq!(
            data_root_from(Some(base.as_os_str()), "App"),
            base.join("App")
        );
    }

    #[test]
    fn unset_or_empty_local_app_data_falls_back_to_temp() {
        let temp = std::env::temp_dir().join("App");
        assert_eq!(data_root_from(None, "App"), temp);
        assert_eq!(data_root_from(Some(OsStr::new("")), "App"), temp);
    }

    #[test]
    fn theme_choice_default_and_round_trip() {
        let missing: Settings = serde_json::from_str(r#"{"hotkey":"Ctrl+Alt+R"}"#).unwrap();
        assert_eq!(missing.theme, ThemeChoice::default());
        assert_eq!(
            ThemeChoice::default(),
            ThemeChoice::FollowSystem {
                light: ThemeId::DefaultLight,
                dark: ThemeId::DefaultDark
            }
        );
        for theme in [
            ThemeChoice::Fixed {
                theme: ThemeId::NordPolarNight,
            },
            ThemeChoice::FollowSystem {
                light: ThemeId::GruvboxLight,
                dark: ThemeId::TokyoNightNight,
            },
        ] {
            let s = Settings {
                theme,
                ..Settings::default()
            };
            let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
            assert_eq!(back.theme, theme);
        }
    }

    #[test]
    fn an_unknown_theme_falls_back_without_losing_the_settings() {
        let s: Settings = serde_json::from_str(
            r#"{"hotkey":"Ctrl+Alt+F9","theme":{"mode":"fixed","theme":"from_the_future"}}"#,
        )
        .unwrap();
        assert_eq!(s.theme, ThemeChoice::default());
        assert_eq!(s.hotkey, "Ctrl+Alt+F9");
    }

    #[test]
    fn theme_list_puts_light_themes_first() {
        let first_dark = ThemeId::ALL.iter().position(|t| t.is_dark()).unwrap();
        assert!(ThemeId::ALL[..first_dark].iter().all(|t| !t.is_dark()));
        assert!(ThemeId::ALL[first_dark..].iter().all(|t| t.is_dark()));
    }

    #[test]
    fn data_root_is_the_app_named_root() {
        assert_eq!(data_root(), data_root_named(APP_DIR_NAME));
        assert_eq!(data_root().file_name(), Some(OsStr::new("ScribeHook")));
    }
}
