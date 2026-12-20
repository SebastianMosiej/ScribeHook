//! Persistent user settings: model, defaults, migrations and atomic storage.

use crate::destination::{Destination, DestinationId, DestinationKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;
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

/// A speech-to-text service. A new one is a variant here (in [`Self::ALL`] and the
/// names of its API key below) and an arm in [`crate::transcribe::build_transcriber`].
#[derive(
    Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default,
)]
pub enum TranscriptionProvider {
    /// ElevenLabs Scribe.
    #[default]
    #[serde(rename = "elevenlabs")]
    ElevenLabs,
}

impl TranscriptionProvider {
    /// Every service.
    pub const ALL: [Self; 1] = [Self::ElevenLabs];

    /// The command-line name of the service's API key.
    pub fn key_cli_name(self) -> &'static str {
        match self {
            Self::ElevenLabs => "elevenlabs-api-key",
        }
    }

    /// The Credential Manager account of the service's API key. ElevenLabs keeps the
    /// name its key had before other services were possible, so a stored key stays found.
    pub fn key_account(self) -> &'static str {
        match self {
            Self::ElevenLabs => "elevenlabs_api_key",
        }
    }
}

/// The speech-to-text service and how to use it. The fields mean the same for every
/// service; each adapter maps them to its own API.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct TranscriptionSettings {
    pub provider: TranscriptionProvider,
    /// The service's model id.
    pub model: String,
    /// The language as a 2- or 3-letter code; empty: the service detects it per note.
    pub language: String,
    /// The service's address; empty: its own. Another one serves EU data residency or
    /// a proxy.
    pub base_url: String,
    /// Tag non-speech audio such as laughter, where the service can.
    pub tag_audio_events: bool,
}

impl Default for TranscriptionSettings {
    fn default() -> Self {
        Self {
            provider: TranscriptionProvider::default(),
            model: "scribe_v1".into(),
            language: String::new(),
            base_url: String::new(),
            tag_audio_events: false,
        }
    }
}

/// The UI language: a BCP-47 tag (`"en"`, `"pl"`) or `"system"` (the Windows UI
/// language). Any tag is kept as written, so a language a newer version added survives a
/// downgrade and a save (shown in English meanwhile). Which tags have a translation is
/// the app's business, not the settings'.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct UiLanguage(String);

impl UiLanguage {
    const SYSTEM: &str = "system";

    /// Follow the Windows UI language.
    pub fn system() -> Self {
        Self(Self::SYSTEM.to_owned())
    }

    /// The language with BCP-47 tag `tag`.
    pub fn tag(tag: impl Into<String>) -> Self {
        Self(tag.into())
    }

    /// Whether the Windows UI language is followed.
    pub fn is_system(&self) -> bool {
        self.0.eq_ignore_ascii_case(Self::SYSTEM)
    }

    /// The tag as written (`"system"` when following Windows).
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// English, the app's default (§6.8b).
impl Default for UiLanguage {
    fn default() -> Self {
        Self::tag("en")
    }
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
    /// The speech-to-text service and how to use it.
    pub transcription: TranscriptionSettings,
    pub source: String,
    pub quality: Quality,
    pub max_recording_min: u32,
    pub work_dir: Option<PathBuf>,
    pub archive: ArchiveSettings,
    pub disk: DiskSettings,
    pub failed_reminder_days: u32,
    /// How long a note is retried before it is failed ([`Settings::give_up_after`]).
    pub give_up_after_hours: u32,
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
            schema_version: SCHEMA_VERSION,
            hotkey: "Ctrl+Alt+R".into(),
            microphones: Vec::new(),
            transcription: TranscriptionSettings::default(),
            source: "windows-scribehook".into(),
            quality: Quality::default(),
            max_recording_min: 30,
            work_dir: None,
            archive: ArchiveSettings::default(),
            disk: DiskSettings::default(),
            failed_reminder_days: crate::retention::FAILED_REMINDER_DAYS,
            give_up_after_hours: crate::retry::GIVE_UP_HOURS_DEFAULT,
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
    /// How long a stage is retried, held to [`crate::limits::GIVE_UP_HOURS`] (an
    /// edited file cannot give up at once or never).
    pub fn give_up_after(&self) -> std::time::Duration {
        let range = crate::limits::GIVE_UP_HOURS;
        let hours = self.give_up_after_hours.clamp(*range.start(), *range.end());
        std::time::Duration::from_secs(u64::from(hours) * 3600)
    }

    /// The recording limit in minutes, held to [`crate::limits::RECORDING_MINUTES`] (an
    /// edited file cannot record without end, or past what a WAV file holds).
    pub fn recording_limit_min(&self) -> u32 {
        let range = crate::limits::RECORDING_MINUTES;
        self.max_recording_min.clamp(*range.start(), *range.end())
    }

    /// The configured job directory, or [`crate::paths::default_work_dir`].
    pub fn effective_work_dir(&self) -> PathBuf {
        self.work_dir
            .clone()
            .unwrap_or_else(crate::paths::default_work_dir)
    }
}

/// The settings schema this build writes. A file with a higher `schema_version` was
/// written by a newer build: it is read as far as understood and never saved over.
pub const SCHEMA_VERSION: u32 = 2;

/// Upgrades older settings documents to the current schema, one step per version,
/// keyed on the document's `schema_version`.
fn migrate(mut value: serde_json::Value) -> serde_json::Value {
    let version = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    if version < 2 {
        transcription_into_its_block(&mut value);
    }
    value
}

/// v1 to v2: the ElevenLabs fields at the top level move into `transcription`.
fn transcription_into_its_block(value: &mut serde_json::Value) {
    let Some(doc) = value.as_object_mut() else {
        return;
    };
    let mut block = serde_json::Map::new();
    for (old, new) in [
        ("model_id", "model"),
        ("transcription_language", "language"),
        ("tag_audio_events", "tag_audio_events"),
        ("transcription_base_url", "base_url"),
    ] {
        if let Some(v) = doc.remove(old) {
            block.insert(new.to_owned(), v);
        }
    }
    if !block.is_empty() && !doc.contains_key("transcription") {
        doc.insert("transcription".to_owned(), block.into());
    }
    doc.insert("schema_version".to_owned(), 2.into());
}

/// What a settings file held, as far as this build understands it.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// The settings, with defaults for whatever could not be read.
    pub settings: Settings,
    /// Values this build could not read, as paths such as `quality` or
    /// `destinations[1]`: they keep their defaults, a list item is left out.
    pub skipped: Vec<String>,
    /// The `schema_version` of a file written by a newer build.
    pub newer: Option<u32>,
    /// The file was not JSON: it was moved here and defaults stand in for it.
    pub moved_aside: Option<PathBuf>,
    /// A copy of a file with skipped values, kept because the next save drops them: a
    /// new one, or an identical one an earlier start kept. `None` when it could not be
    /// made (best effort: the settings are used all the same).
    pub copy: Option<PathBuf>,
}

impl From<Settings> for Loaded {
    fn from(settings: Settings) -> Self {
        Self {
            settings,
            skipped: Vec::new(),
            newer: None,
            moved_aside: None,
            copy: None,
        }
    }
}

/// Reads the settings file: missing, empty or whitespace-only gives defaults. A value
/// this build does not understand (a newer build's choice, a hand edit) keeps its
/// default instead of failing the whole file; see [`Loaded::skipped`].
///
/// # Errors
/// The file cannot be read, or is not JSON at all.
pub fn read(path: &Path) -> Result<Loaded, SettingsError> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Settings::default().into());
        }
        Err(e) => return Err(e.into()),
    };
    if text.trim().is_empty() {
        return Ok(Settings::default().into());
    }
    let value: serde_json::Value = serde_json::from_str(&text)?;
    let newer = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .filter(|v| *v > u64::from(SCHEMA_VERSION))
        .map(|v| u32::try_from(v).unwrap_or(u32::MAX));
    let value = migrate(value);
    let mut loaded = match serde_json::from_value::<Settings>(value.clone()) {
        Ok(settings) => Loaded::from(settings),
        Err(_) => {
            let mut skipped = Vec::new();
            let settings = read_leniently(value, &mut skipped);
            Loaded {
                skipped,
                ..Loaded::from(settings)
            }
        }
    };
    loaded.newer = newer;
    Ok(loaded)
}

/// [`read`]'s settings alone.
pub fn load(path: &Path) -> Result<Settings, SettingsError> {
    read(path).map(|l| l.settings)
}

/// Like [`read`], and keeps what it cannot use: a file that is not JSON is renamed to
/// `<file name>.corrupt-<YYYYMMDD-HHMMSS>` (UTC, same directory, never deleted) and
/// defaults stand in for it; a file with skipped values is copied to that name, unless
/// a newer build wrote it (it is never saved over, so nothing is lost). The copy is best
/// effort and made once while the file stays the same; neither ever replaces a file.
pub fn load_or_recover(path: &Path) -> Result<Loaded, SettingsError> {
    match read(path) {
        Ok(mut loaded) => {
            if !loaded.skipped.is_empty() && loaded.newer.is_none() {
                loaded.copy = keep_copy(path);
            }
            Ok(loaded)
        }
        Err(SettingsError::Json(_)) => {
            let backup = corrupt_names(path)
                .find(|p| !p.exists())
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::AlreadyExists))?;
            std::fs::rename(path, &backup)?;
            Ok(Loaded {
                moved_aside: Some(backup),
                ..Loaded::from(Settings::default())
            })
        }
        Err(e) => Err(e),
    }
}

/// A copy of `path` under a `.corrupt-` name: the newest one already there when it holds
/// the same bytes (each start would add one more), else a new one. Best effort: `None`
/// when it cannot be made, and the settings that were read are used all the same.
fn keep_copy(path: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(path).ok()?;
    if let Some(same) = newest_copy(path).filter(|c| std::fs::read(c).is_ok_and(|b| b == bytes)) {
        return Some(same);
    }
    match write_new(corrupt_names(path), &bytes) {
        Ok(copy) => Some(copy),
        Err(e) => {
            tracing::warn!(kind = ?e.kind(), "settings copy not kept; the settings are used");
            None
        }
    }
}

/// Writes `bytes` to the first of `names` not taken yet; never over an existing file.
fn write_new(names: impl Iterator<Item = PathBuf>, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write as _;
    for name in names {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&name)
        {
            Ok(mut file) => {
                return match file.write_all(bytes) {
                    Ok(()) => Ok(name),
                    Err(e) => {
                        drop(file);
                        // A part of a copy would pass for a copy.
                        let _ = std::fs::remove_file(&name);
                        Err(e)
                    }
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// The newest `<file name>.corrupt-*` next to `path` (the UTC stamp, and the number
/// after it, sort by time).
fn newest_copy(path: &Path) -> Option<PathBuf> {
    let prefix = corrupt_prefix(path);
    std::fs::read_dir(path.parent()?)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| e.path())
        .max()
}

/// `<file name>.corrupt-` for `path`.
fn corrupt_prefix(path: &Path) -> String {
    format!(
        "{}.corrupt-",
        path.file_name().unwrap_or_default().to_string_lossy()
    )
}

/// The names a file kept aside from `path` may take, the first free one being used:
/// `<file name>.corrupt-<YYYYMMDD-HHMMSS>` next to `path`, then the same with `-1` to
/// `-9` (more than one in a second).
fn corrupt_names(path: &Path) -> impl Iterator<Item = PathBuf> {
    let base = format!("{}{}", corrupt_prefix(path), utc_stamp());
    let path = path.to_path_buf();
    (0..10).map(move |i| {
        path.with_file_name(if i == 0 {
            base.clone()
        } else {
            format!("{base}-{i}")
        })
    })
}

/// One step of a path into a settings document.
enum Step {
    Key(String),
    Item(usize),
}

/// `steps` as a readable path, e.g. `disk.block` or `destinations[1]`.
fn path_name(steps: &[Step]) -> String {
    let mut s = String::new();
    for step in steps {
        match step {
            Step::Key(k) if s.is_empty() => s.push_str(k),
            Step::Key(k) => {
                s.push('.');
                s.push_str(k);
            }
            Step::Item(i) => {
                let _ = write!(s, "[{i}]");
            }
        }
    }
    s
}

/// The object holding the last key of `steps` (all of them keys), and that key.
fn parent_of<'a>(
    root: &'a mut serde_json::Value,
    steps: &'a [Step],
) -> Option<(&'a mut serde_json::Map<String, serde_json::Value>, &'a str)> {
    let (Step::Key(last), above) = steps.split_last()? else {
        return None;
    };
    let mut v = root;
    for step in above {
        let Step::Key(k) = step else { return None };
        v = v.as_object_mut()?.get_mut(k)?;
    }
    Some((v.as_object_mut()?, last))
}

/// The value at `steps`, if there is one.
fn get_at(root: &mut serde_json::Value, steps: &[Step]) -> Option<serde_json::Value> {
    if steps.is_empty() {
        return Some(root.clone());
    }
    let (map, key) = parent_of(root, steps)?;
    map.get(key).cloned()
}

/// Sets the value at `steps`, or removes it for `None`.
fn put_at(root: &mut serde_json::Value, steps: &[Step], value: Option<serde_json::Value>) {
    if steps.is_empty() {
        if let Some(v) = value {
            *root = v;
        }
        return;
    }
    if let Some((map, key)) = parent_of(root, steps) {
        match value {
            Some(v) => {
                map.insert(key.to_owned(), v);
            }
            None => {
                map.remove(key);
            }
        }
    }
}

fn parses(root: &serde_json::Value) -> bool {
    serde_json::from_value::<Settings>(root.clone()).is_ok()
}

/// `file` laid over the defaults value by value. A value that would make the whole
/// unreadable keeps its default; an object is tried key by key and a list item by item
/// (a bad item is left out). The paths of what was left out go to `skipped`.
fn read_leniently(file: serde_json::Value, skipped: &mut Vec<String>) -> Settings {
    let mut root = serde_json::to_value(Settings::default()).unwrap_or_default();
    lay_over(&mut root, &mut Vec::new(), file, skipped);
    serde_json::from_value(root).unwrap_or_default()
}

/// Lays `value` over `root` at `steps` as far as it keeps `root` readable; `true` when
/// any of it was taken.
fn lay_over(
    root: &mut serde_json::Value,
    steps: &mut Vec<Step>,
    value: serde_json::Value,
    skipped: &mut Vec<String>,
) -> bool {
    let old = get_at(root, steps);
    put_at(root, steps, Some(value.clone()));
    if parses(root) {
        return true;
    }
    put_at(root, steps, old.clone());
    match value {
        serde_json::Value::Object(map) if old.as_ref().is_some_and(|o| o.is_object()) => {
            let before = skipped.len();
            let mut taken = false;
            for (k, v) in map {
                steps.push(Step::Key(k));
                taken |= lay_over(root, steps, v, skipped);
                steps.pop();
            }
            if !taken {
                // Nothing in it could be used (such as an unknown kind of a choice):
                // the object as a whole was skipped.
                skipped.truncate(before);
                skipped.push(path_name(steps));
            }
            taken
        }
        serde_json::Value::Array(items) => {
            put_at(root, steps, Some(serde_json::Value::Array(Vec::new())));
            if !parses(root) {
                put_at(root, steps, old);
                skipped.push(path_name(steps));
                return false;
            }
            let mut kept = Vec::new();
            for (i, item) in items.into_iter().enumerate() {
                kept.push(item);
                put_at(root, steps, Some(serde_json::Value::Array(kept.clone())));
                if !parses(root) {
                    kept.pop();
                    put_at(root, steps, Some(serde_json::Value::Array(kept.clone())));
                    steps.push(Step::Item(i));
                    skipped.push(path_name(steps));
                    steps.pop();
                }
            }
            true
        }
        _ => {
            skipped.push(path_name(steps));
            false
        }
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

    #[test]
    fn a_kept_copy_never_replaces_a_file_and_fails_where_it_cannot_be_written() {
        let dir = tempfile::tempdir().unwrap();
        let taken = dir.path().join("a");
        let free = dir.path().join("b");
        std::fs::write(&taken, "old").unwrap();
        let names = [taken.clone(), free.clone()].into_iter();
        assert_eq!(write_new(names, b"new").unwrap(), free);
        assert_eq!(std::fs::read_to_string(&taken).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&free).unwrap(), "new");
        let nowhere = dir.path().join("missing").join("c");
        assert!(write_new(std::iter::once(nowhere), b"new").is_err());
    }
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
