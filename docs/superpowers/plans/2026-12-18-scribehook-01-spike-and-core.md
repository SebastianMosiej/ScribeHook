# ScribeHook – Plan 1: UI spike + headless core

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Prove the UI stack and microphone start latency with a throwaway spike, then build the complete headless core of ScribeHook (settings, secrets, queue, transcription, webhook, archive, recording) plus a developer CLI that runs the whole flow end to end without the desktop UI.

**Architecture:** Cargo workspace. `scribehook-core` is a library with no UI: it returns codes/enums, never user-facing sentences (UI translates them, spec §6.8b). The recorder runs on its own thread (WASAPI/COM); the pipeline worker is async (tokio) and processes a durable on-disk job queue FIFO. `scribehook-dev` is a CLI used for manual end-to-end checks. The desktop app (tray, hotkey, widget, settings, i18n) is **Plan 2**, written after Task 0 decides the UI stack.

**Tech Stack:** Rust 2024 edition (toolchain pinned to 1.100.1), tokio, reqwest (rustls, multipart, stream), serde/serde_json, chrono, uuid (v7), hmac + sha2 + hex, keyring (Windows Credential Manager backend), wasapi, rubato, hound, tracing + tracing-appender, windows (Win32 FFI), async-trait, crossbeam-channel, wiremock + tempfile (tests).

**Spec:** `docs/superpowers/specs/2026-12-18-scribehook-rust-design.md`. Section numbers below (§x.y) refer to it.

## Global Constraints

- Toolchain pinned: `rust-toolchain.toml` channel `1.100.1`, workspace `rust-version = "1.100"` (user updated rustup on 2026-12-18; spike's 1.91 limits no longer apply — use current crate versions).
- Windows 10/11 x64 only. One `.exe` per binary, no external programs (no ffmpeg, no curl).
- Secrets (`elevenlabs_api_key`, and per destination `destination:<id>:url` / `destination:<id>:secret`, §6.4a) only in Windows Credential Manager, service name `ScribeHook`; never in `settings.json`, logs or command lines.
- Logs: never secrets, never transcript text; webhook URL logged as host only. Logs in English.
- All documents (notes, checklists, README) in English; app default UI language English (Polish and System selectable).
- Core returns codes/enums with parameters, never translated strings (§6.8b).
- Data root: `%LOCALAPPDATA%\ScribeHook` — `settings.json`, `jobs\`, `archive\`, `logs\`.
- Size units: 1 MB = 1 000 000 bytes, 1 GB = 1 000 000 000 bytes (spec values are decimal).
- Audio on disk: WAV, 16-bit PCM, mono. Quality 16 / 24 / 48 kHz; default 16 kHz.
- Resampling only through `rubato` with an anti-aliasing (sinc or FFT) resampler; naive decimation forbidden (§6.1).
- ElevenLabs: `POST {base}/v1/speech-to-text`, base `https://api.elevenlabs.io`, header `xi-api-key`; 16 kHz → raw PCM body + `file_format=pcm_s16le_16`; 24/48 kHz → whole WAV + `file_format=other`.
- A recording is never lost: nothing deletes `Failed` jobs automatically; low disk never deletes anything (§6.2a).
- Repo rules (user): atomic commits; **no Claude attribution of any kind** in commits/PRs; work on branch `feat/core` off `main`; after each task tick it in this file with `<hash>` on `<branch>`; after each task run five parallel Sonnet reviewers (correctness, dedup, integration, style, goal-drift) and fix real findings.
- Every Problem / ErrorClass / FailureClass mapping lives in exactly one table (single place to edit).
- Destinations (§6.4a): one active destination at a time; a platform (Make, Zapier, n8n, …) is a `DestinationKind` + one preset row, never a code path in the worker. Jobs remember their `destination_id`.

## Review Focus

1. Transcript with Polish diacritics, emoji, quotes, backslashes, newlines → webhook body is valid UTF-8 JSON with the text byte-identical after parsing → test `payload_roundtrips_polish_and_emoji` (Task 7).
2. App killed mid-recording (WAV header sizes stale) → on restart the WAV is repaired, playable, and the job continues as `Recorded` → tests `repair_wav_fixes_sizes_after_truncated_header` (Task 12) and `resume_turns_recording_into_recorded_and_repairs_wav` (Task 11).
3. Laptop sleeps through a backoff wait or the 24 h window → due jobs run right after wake; the 24 h window uses stored wall-clock `first_failure_at`, not uptime → test `job_due_after_sleep_runs_immediately` (Task 11) and `exhausted_after_24h_wall_clock` (Task 5).
4. Device delivers 44.1 kHz stereo f32 (not 48 kHz mono) → downmix + resample produce correct duration at target rate → test `downmix_and_resample_44100_stereo_to_16k` (Task 12).
5. ElevenLabs answers 200 with JSON lacking `text`, or non-JSON → job `Failed/Content` with detail, no panic, audio kept → test `elevenlabs_200_without_text_is_content_error` (Task 8).

---

### Task 0: Throwaway UI + latency spike (no TDD) — ✅ done: `75fc974`, `3e1c852` on `feat/core` (manual focus checks 1–3 pending with the user)

**Files:**
- Create: `spikes/ui-spike/` (own `Cargo.toml`, NOT a workspace member)
- Create: `docs/spikes/2026-12-18-ui-spike.md` (findings — the only thing kept)

- [x] **Step 1:** Build a single event loop with `tray-icon` (menu: Open window / Quit), `global-hotkey` (Ctrl+Alt+R), and `eframe`/`egui` (or winit + egui) showing: (a) a 254×80 widget: undecorated, always on top, semi-transparent, draggable, `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST`; (b) a normal settings window whose ✕ hides it without ending the process.
- [x] **Step 2:** Verify by hand and record in the note: typing in Notepad continues uninterrupted when the hotkey shows the widget and when its buttons are clicked; the settings window opens/closes repeatedly; Quit from tray ends the process; the app stays alive with no window open.
- [x] **Step 3:** WASAPI latency: with the `wasapi` crate open a shared-mode capture client on `Microphone (Ünicode USB Mic)` at startup; on hotkey call `start_stream()` and measure hotkey→first non-empty buffer. Record 10 runs (min/median/max) with (a) client pre-initialised and (b) initialised on hotkey.
- [x] **Step 4:** Write `docs/spikes/2026-12-18-ui-spike.md`: chosen UI stack (egui vs plain Win32 via `windows` crate) with the reason; latency table; any crate quirks. **If median latency (a) > 300 ms: stop and ask the user** "microphone permanently open (faster, privacy icon lit)" vs "accept the delay + start beep" (spec §9).
- [x] **Step 5:** Commit only the note: `git add docs/spikes && git commit -m "Spike: UI stack and WASAPI start latency findings"`.

---

### Task 1: Workspace + settings model — ✅ done: `9feda86`, `960edf6` on `feat/core`

**Files:**
- Create: `Cargo.toml` (workspace: `crates/scribehook-core`, `crates/scribehook-dev`; `resolver = "3"`; `[workspace.package] rust-version = "1.100"`, `edition = "2024"`; `exclude = ["spikes"]`), `rust-toolchain.toml` (`channel = "1.100.1"`, components clippy + rustfmt), `crates/scribehook-core/Cargo.toml`, `src/lib.rs`, `src/settings.rs`
- Test: `crates/scribehook-core/tests/settings.rs`

**Interfaces — Produces:**
```rust
pub enum Quality { Khz16, Khz24, Khz48 }            // default Khz16
impl Quality { pub fn sample_rate(self) -> u32; pub fn bytes_per_min(self) -> u64 } // 1_920_000 / 2_880_000 / 5_760_000
pub enum MicGroup { Preferred, Neutral, Blocked }
pub struct MicEntry { pub id: String, pub last_name: String, pub group: MicGroup } // Preferred order = Vec order
pub enum BlockMode { Fixed { bytes: u64 }, FromLimit }
pub struct DiskSettings { pub warn_bytes: u64, pub block: BlockMode }
pub struct ArchiveSettings { pub enabled: bool, pub dir: Option<PathBuf>, pub max_days: u32, pub max_entries: u32 } // 0 = no limit
pub enum UiLanguage { System, Pl, En }
pub struct WindowPlacement { pub x: i32, pub y: i32, pub w: u32, pub h: u32, pub monitor: String }
pub struct Settings {
  pub schema_version: u32, pub hotkey: String, pub microphones: Vec<MicEntry>,
  pub transcription_language: String, pub model_id: String, pub source: String,
  pub tag_audio_events: bool, pub quality: Quality, pub max_recording_min: u32,
  pub work_dir: Option<PathBuf>, pub archive: ArchiveSettings, pub disk: DiskSettings,
  pub failed_reminder_days: u32, pub autostart: bool, pub start_minimized: bool,
  pub close_to_tray: bool, pub notify_on_success: bool, pub ui_language: UiLanguage,
  pub windows: BTreeMap<String, WindowPlacement>,
}
impl Default for Settings
pub fn load(path: &Path) -> Result<Settings, SettingsError>  // missing file → Default; runs migrations
pub fn save(path: &Path, s: &Settings) -> Result<(), SettingsError> // atomic: write `*.tmp` then rename
pub fn data_root() -> PathBuf  // %LOCALAPPDATA%\ScribeHook
```

- [x] **Step 1: Failing tests** in `tests/settings.rs`:
  - `defaults_match_spec`: `schema_version==1`, `hotkey=="Ctrl+Alt+R"`, `transcription_language=="pl"`, `model_id=="scribe_v1"`, `source=="windows-scribehook"`, `!tag_audio_events`, `quality==Khz16`, `max_recording_min==30`, `archive.enabled && max_days==30 && max_entries==500`, `disk.warn_bytes==2_000_000_000`, `disk.block==Fixed{bytes:500_000_000}`, `failed_reminder_days==7`, `!autostart && start_minimized && close_to_tray && !notify_on_success`, `ui_language==En`.
  - `missing_file_loads_defaults`; `save_then_load_roundtrips` (tempdir, non-default values incl. a `MicEntry` with a non-ASCII name); `save_is_atomic_no_tmp_left`; `unknown_fields_are_ignored_and_missing_fields_defaulted` (load JSON `{"schema_version":1,"hotkey":"F13","future":1}` → hotkey F13, rest default).
  - `quality_rates`: sample_rate 16000/24000/48000, bytes_per_min as above.
- [x] **Step 2:** `cargo test -p scribehook-core --test settings` → FAIL (unresolved items).
- [x] **Step 3:** Implement with serde (`#[serde(default)]` on Settings). Migration hook: `fn migrate(value: serde_json::Value) -> serde_json::Value` (v1 = identity) called by `load`.
- [x] **Step 4:** Tests PASS; `cargo clippy --workspace -- -D warnings` clean.
- [x] **Step 5:** Commit `Add workspace and settings model with atomic persistence`.

---

### Task 2: Secrets — ✅ done: `d7d78f8`, `c92f90d` on `feat/core`

**Files:** Create `src/secrets.rs`; Test `tests/secrets.rs`

**Interfaces — Produces:**
```rust
pub enum SecretKey { ElevenLabsApiKey, WebhookUrl, HmacSecret } // account names "elevenlabs_api_key","webhook_url","hmac_secret"
pub trait SecretStore: Send + Sync {
  fn get(&self, k: SecretKey) -> Result<Option<String>, SecretError>;
  fn set(&self, k: SecretKey, v: &str) -> Result<(), SecretError>;
  fn delete(&self, k: SecretKey) -> Result<(), SecretError>;
}
pub struct KeyringStore;   // service "ScribeHook"
pub struct MemoryStore;    // for tests, Mutex<HashMap>
```
- [x] **Step 1:** Tests: `memory_store_set_get_delete`; `keyring_roundtrip` marked `#[ignore]` (touches the real Credential Manager; run manually with `--ignored`) using a test service name override `KeyringStore::with_service("ScribeHook-test")`, deleting afterwards.
- [x] **Step 2:** Run → FAIL. **Step 3:** Implement (keyring with Windows native backend). Empty string on `set` = delete. **Step 4:** PASS (incl. `cargo test -- --ignored keyring_roundtrip` once by hand). **Step 5:** Commit `Add secret store backed by Windows Credential Manager`.

---

### Task 3: Paths, filesystem probe, disk thresholds — ✅ done: `2504e86`, `ac49847` on `feat/core`

**Files:** Create `src/paths.rs`, `src/disk.rs`; Test `tests/disk.rs`, `tests/paths.rs`

**Interfaces — Produces:**
```rust
// paths.rs
pub fn default_work_dir() -> PathBuf      // data_root()\jobs
pub fn default_archive_dir() -> PathBuf   // data_root()\archive
pub trait FsProbe { fn is_network(&self, p:&Path)->bool; fn is_cloud_synced(&self, p:&Path)->bool; fn is_writable(&self, p:&Path)->bool; }
pub struct RealFsProbe; // network: UNC prefix or GetDriveTypeW==DRIVE_REMOTE; cloud: under %OneDrive%/%OneDriveConsumer%/%OneDriveCommercial% or a path component "Dropbox" / "Google Drive" / "My Drive"; writable: create+delete a probe file
pub fn is_cloud_path(p:&Path, env:&dyn Fn(&str)->Option<String>) -> bool // pure, used by RealFsProbe
// disk.rs
pub const BLOCK_FLOOR_BYTES: u64 = 200_000_000;
pub fn block_threshold(mode:&BlockMode, q:Quality, max_recording_min:u32) -> u64 // FromLimit = max(FLOOR, bytes_per_min*min*2)
pub enum DiskStatus { Ok, Warn, Block }
pub fn evaluate(free:u64, warn:u64, block:u64) -> DiskStatus // free < block → Block; free < warn → Warn
pub fn free_bytes(p:&Path) -> std::io::Result<u64> // GetDiskFreeSpaceExW on the volume of p
```
- [x] **Step 1:** Tests: `block_fixed_is_verbatim` (500_000_000); `block_from_limit_16k_30min_hits_floor` (= 200_000_000); `block_from_limit_24k_30min` (= 172_800_000 → floor → 200_000_000); `block_from_limit_48k_30min` (= 345_600_000); `evaluate_levels` (free 2_500_000_000→Ok, 1_000_000_000→Warn, 400_000_000→Block with warn 2e9/block 5e8); `cloud_detection` (`C:\Users\x\OneDrive\notes` with env OneDrive=`C:\Users\x\OneDrive` → true; `D:\Dropbox\a` → true; `C:\Users\x\AppData\Local\ScribeHook` → false); `free_bytes_of_temp_is_positive`.
- [x] **Step 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add path probes and disk space thresholds`.

---

### Task 4: Settings validation (all problems at once) — ✅ done: `c08dd58`, `1247bca` on `feat/core`

**Files:** Create `src/validate.rs`; Test `tests/validate.rs`

**Interfaces — Consumes:** `Settings`, `SecretStore`, `FsProbe`, `disk::block_threshold`. **Produces:**
```rust
pub enum Severity { Error, Warning }      // Error blocks recording
pub enum Problem {
  SecretStoreUnavailable,   // added in review: a failing Credential Manager is not reported as "missing"
  ApiKeyMissing, WebhookUrlMissing, WebhookUrlInvalid, WebhookUrlInsecureHttp,
  NoPreferredMicrophone, MaxRecordingZero,
  WorkDirNotWritable, WorkDirNetwork, WorkDirCloudSynced,
  ArchiveDirNotWritable, ArchiveDirNetwork, ArchiveDirCloudSynced, ArchiveUnbounded,
  WarnNotAboveBlock { warn: u64, block: u64 },
}
impl Problem { pub fn severity(&self) -> Severity }   // ONE match = the severity table
pub fn validate(s:&Settings, secrets:&dyn SecretStore, fs:&dyn FsProbe) -> Vec<Problem>
pub fn has_errors(problems:&[Problem]) -> bool   // "can I record?" — the single predicate for worker, CLI and UI
```
Severity table: Warning = `WebhookUrlInsecureHttp, WorkDirCloudSynced, ArchiveDirNetwork, ArchiveDirCloudSynced, ArchiveUnbounded`; all others Error. Archive checks only when `archive.enabled`. URL valid = parses and scheme http/https.
- [x] **Step 1:** Tests with `MemoryStore` + a fake `FsProbe`: `fresh_install_reports_every_problem_at_once` (no secrets, no mics → contains exactly `ApiKeyMissing, WebhookUrlMissing, NoPreferredMicrophone`, in that order); `complete_config_has_no_problems`; `http_url_is_warning_only`; `ftp_url_invalid`; `network_work_dir_is_error_network_archive_is_warning`; `archive_both_limits_zero_warns`; `warn_must_exceed_block` (warn 300_000_000, Fixed 500_000_000 → `WarnNotAboveBlock{warn:300_000_000, block:500_000_000}`); `neutral_and_blocked_only_means_no_preferred`.
- [x] **Step 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add settings validation that reports all problems at once`.

---

### Task 5: Error classification + retry schedule — ✅ done: `e350e42` on `feat/core`

**Files:** Create `src/errors.rs`, `src/retry.rs`; Test `tests/retry.rs`

**Interfaces — Produces:**
```rust
pub enum ErrorClass { Retryable, Config, Content }
pub enum Stage { Transcription, Delivery }
pub struct StageError { pub stage: Stage, pub class: ErrorClass, pub http_status: Option<u16>, pub detail: String } // detail: short, no secrets, no transcript
pub fn classify_http(status: u16) -> ErrorClass   // THE table: 401,403,404→Config; 408,429,500..=599→Retryable; other 4xx→Content
pub fn classify_transport(e: &reqwest::Error) -> ErrorClass // timeout/connect/body → Retryable
pub const BACKOFF: [Duration; 5] = [10s, 30s, 120s, 600s, 1800s]; // then 3600s
pub const GIVE_UP_AFTER: Duration = 24h;
pub fn next_delay(attempt: u32) -> Duration       // attempt 1→10s … 5→1800s, ≥6→3600s
pub fn is_exhausted(first_failure_at: DateTime<Utc>, now: DateTime<Utc>) -> bool // now - first >= 24h
```
- [x] **Step 1:** Tests: `http_table` (401,403,404→Config; 408,429,500,502,503→Retryable; 400,413,415,422→Content); `backoff_sequence` (attempts 1..=7 → 10,30,120,600,1800,3600,3600 s); `exhausted_after_24h_wall_clock` (23h59m → false, 24h → true).
- [x] **Step 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add HTTP error classification and retry schedule`.

---

### Task 5A: Destination profiles (Make / Zapier / n8n / generic) — added 2026-12-18 (§6.4a) — ✅ done: `4488a6d`, `b3c512a` on `feat/core`

**Files:** Create `src/destination.rs`; Modify `src/settings.rs` (two fields), `src/secrets.rs` (per-destination keys), `src/validate.rs` (active-destination checks); Test `tests/destination.rs`, update `tests/settings.rs`, `tests/secrets.rs`, `tests/validate.rs`

**Interfaces — Consumes:** Tasks 1, 2, 4. **Produces:**
```rust
pub struct DestinationId(pub String);           // stable slug, e.g. "default", "make-1"; serde transparent
pub enum DestinationKind { Generic, Make, Zapier, N8n }
pub enum PayloadFormat { ScribeHookV1 }          // §6.4 flat JSON; more formats later, one encoder each
pub enum AuthMode { None, Hmac, HeaderToken { header: String } }
pub struct Destination { pub id: DestinationId, pub kind: DestinationKind, pub name: String, pub payload_format: PayloadFormat, pub auth: AuthMode }
pub struct Preset { pub payload_format: PayloadFormat, pub auth: AuthMode, pub expected_hosts: &'static [&'static str] } // "*.make.com" style suffix match
impl DestinationKind { pub const ALL: [DestinationKind; 4]; pub fn preset(self) -> Preset }  // THE preset table: one match
// added in review: DestinationKind::as_str() + FromStr (THE kind-name table for the CLI, == serde names); DestinationId: new()->Option, FromStr, Display, Ord; slug ^[a-z0-9][a-z0-9-]{0,31}$
// validate also has DuplicateDestinationId (Error)
impl Destination { pub fn from_preset(id: DestinationId, kind: DestinationKind, name: &str) -> Self }
pub fn host_matches(kind: DestinationKind, url: &url::Url) -> bool   // true when expected_hosts is empty (Generic)
// settings.rs: Settings gains `destinations: Vec<Destination>` (default: one Generic "default") and `active_destination: DestinationId` (default "default")
// secrets.rs: SecretKey becomes { ElevenLabsApiKey, DestinationUrl(DestinationId), DestinationSecret(DestinationId) } (no longer Copy);
//   account(): "elevenlabs_api_key", "destination:<id>:url", "destination:<id>:secret"; target_name format unchanged ("ScribeHook:<account>")
// validate.rs: new Problem variants ActiveDestinationMissing (Error), DestinationSecretMissing (Error: HeaderToken without secret),
//   DestinationUrlUnexpectedHost (Warning); WebhookUrl* problems now refer to the active destination's URL
```
Presets: `Generic` → V1, `Hmac`, no hosts; `Make` → V1, `None`, `["make.com"]`; `Zapier` → V1, `None`, `["hooks.zapier.com"]`; `N8n` → V1, `Hmac`, no hosts (self-hosted). `Hmac`/`HeaderToken` apply only when the destination secret is set, except `HeaderToken`, which requires one.
- [x] **Step 1:** Tests: `presets_table` (each kind's preset as above); `from_preset_copies_preset`; `host_matches_suffix` (`https://hook.eu2.make.com/x` matches Make, `https://example.com` does not, Generic matches anything, `https://evilmake.com` does NOT match Make); `default_settings_have_one_generic_active_destination`; `old_settings_without_destinations_load_defaults`; `destination_secret_accounts` (`DestinationUrl("make-1")` → `"destination:make-1:url"`); validate: `missing_active_destination_is_error`, `zapier_kind_with_make_url_warns`, `header_token_without_secret_is_error`, and the existing validate tests keep passing with secrets stored under the default destination.
- [x] **Step 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add destination profiles with a single preset table`.

---

### Task 6: Job model + on-disk job store — ✅ done: `f7374ae`, `f496a2a`, `cac1f17`, `28c1ba7` on `feat/core`

**Files:** Create `src/jobs/mod.rs`, `src/jobs/store.rs`; Test `tests/jobs.rs`

**Interfaces — Produces:**
```rust
pub type JobId = uuid::Uuid;  // v7
pub enum JobState { Recording, Recorded, Transcribed, Delivered, Failed, Discarded }
pub enum FailureClass { Config, Content, Exhausted }
pub enum UploadMode { RawPcm16k, WavFile }   // Khz16 → RawPcm16k, else WavFile
pub struct Transcript { pub text: String, pub language: Option<String> }
pub struct Job {
  pub id: JobId, pub state: JobState, pub created_at: DateTime<Utc>, pub recorded_at_local: DateTime<FixedOffset>,
  pub duration_ms: u64, pub sample_rate: u32, pub upload_mode: UploadMode, pub device_name: String,
  pub attempts: u32, pub first_failure_at: Option<DateTime<Utc>>, pub next_attempt_at: Option<DateTime<Utc>>,
  pub failure: Option<FailureClass>, pub last_error: Option<StageError>, pub transcript: Option<Transcript>,
  pub delivered_at: Option<DateTime<Utc>>,
  pub destination_id: DestinationId,   // snapshot at creation (§6.4a): switching the active destination never re-routes queued jobs
}
pub struct JobStore { root: PathBuf }
impl JobStore {
  pub fn open(root:&Path) -> io::Result<Self>;
  pub fn create(&self, now: DateTime<Utc>, local: DateTime<FixedOffset>, q: Quality, device_name:&str, destination: &DestinationId) -> io::Result<Job>; // dir jobs\<id>\, state Recording
  pub fn audio_path(&self, id: JobId) -> PathBuf;   // jobs\<id>\audio.wav
  pub fn save(&self, j:&Job) -> io::Result<()>;      // job.json atomic (tmp + rename)
  pub fn load_all(&self) -> io::Result<Vec<Job>>;    // sorted by id (= time order); corrupt job.json → skipped + logged, dir untouched
  pub fn remove(&self, id: JobId) -> io::Result<()>; // whole dir, not via Recycle Bin
  pub fn job_dir(&self, id: JobId) -> PathBuf;
  pub fn relocate(&mut self, to:&Path) -> io::Result<()>; // §6.8a: caller guarantees idle; same volume → rename each job dir, else copy + size check + remove source; root switches only after all jobs moved
// added in review: jobs::{JOB_FILE, AUDIO_FILE} consts; UploadMode::for_quality(Quality) (exhaustive); FailureClass::from_terminal(ErrorClass) -> Option<FailureClass>;
// root = dir directly holding <id>\ dirs (pass paths::default_work_dir()); load_all skips non-canonical-uuid names (incl. `.<id>.moved` leftovers);
// crate-private fs_move::move_dir(src,dst): dst must be absent; rename, else copy + sync_all + size check + rename src aside `.<id>.moved` + best-effort delete — reuse in Task 10
}
```
- [x] **Step 1:** Tests: `create_save_load_roundtrip` (incl. `destination_id`); `ids_sort_in_creation_order` (3 jobs created at increasing times); `save_is_atomic`; `corrupt_job_json_is_skipped_not_deleted`; `remove_deletes_dir`; `relocate_moves_all_jobs_and_switches_root` (2 jobs, tempdir → other tempdir; load_all on new root returns both, old dirs gone).
- [x] **Step 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add job model and atomic on-disk job store`.

---

### Task 7: Webhook payload + HMAC — ✅ done: `4e825a8` on `feat/core`

**Files:** Create `src/payload.rs`; Test `tests/payload.rs`

**Interfaces — Produces:**
```rust
#[derive(Serialize)] pub struct Payload {
  pub text: String, pub timestamp: String /* "YYYY-MM-DD HH:mm:ss" local */, pub duration_sec: u64,
  pub source: String, pub id: String, pub schema_version: u32 /* 1 */, pub recorded_at: String /* RFC 3339 with offset */,
  pub language: Option<String>, pub app_version: String,
  #[serde(skip_serializing_if = "Option::is_none")] pub test: Option<bool>,
}
pub fn build_payload(job:&Job, source:&str) -> Payload  // field order exactly as above; duration_sec = duration_ms/1000 rounded down
pub fn sign(secret:&[u8], unix_ts:i64, body:&[u8]) -> String  // "sha256=" + lowercase hex(HMAC_SHA256(secret, "{ts}." + body))
pub fn encode(format: PayloadFormat, p:&Payload) -> Vec<u8>  // ONE match over PayloadFormat (§6.4a); ScribeHookV1 = serde_json bytes of Payload
```
- [x] **Step 1:** Tests: `field_order_and_formats` (serialize → string starts with `{"text":` and keys appear in the order above; `timestamp=="2026-12-18 10:00:00"`, `recorded_at=="2026-12-18T10:00:00+01:00"`, `duration_sec==12` for 12_999 ms); `payload_roundtrips_polish_and_emoji` (text `Zażółć "cyt" \ ą😀\nlinia2` → `serde_json::from_slice` gives identical text); `test_flag_omitted_when_none`; `encode_v1_equals_serde_json`; `hmac_vector`: `sign(b"test-secret", 1766052000, "{\"text\":\"Zażółć\"}".as_bytes()) == "sha256=e022f45b8b5dd13efcc4d96b0ac53a97dca12c077424965f76db87eb5006ee4b"`.
- [x] **Step 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add webhook payload and HMAC signing`.

---

### Task 8: ElevenLabs transcriber — ✅ done: `75dc707`, `c778304`, `1a25866` on `feat/core`

**Files:** Create `src/transcribe/mod.rs`, `src/transcribe/elevenlabs.rs`; Test `tests/elevenlabs.rs` (wiremock)

**Interfaces — Consumes:** `StageError`, `classify_http`, `classify_transport`, `UploadMode`, `Transcript`. **Produces:**
```rust
pub struct AudioUpload { pub path: PathBuf, pub mode: UploadMode, pub duration_ms: u64 }
#[async_trait] pub trait Transcriber: Send + Sync { async fn transcribe(&self, a:&AudioUpload) -> Result<Transcript, StageError>; }
pub struct ElevenLabsConfig { pub base_url: String, pub api_key: String, pub model_id: String, pub language: String, pub tag_audio_events: bool }
pub struct ElevenLabs { /* reqwest::Client */ } impl ElevenLabs { pub fn new(cfg: ElevenLabsConfig) -> Self }
// added in review: ElevenLabsConfig::from_settings(&Settings, api_key) = THE settings mapping (empty base_url = default); redirects never followed (Policy::none) so xi-api-key never reaches another host;
// errors.rs gained StageError::new, StageError::http(stage, status, service) and transport_kind(&reqwest::Error) — Task 9 reuses them
```
Request: multipart fields `model_id`, `file_format` (`pcm_s16le_16` for RawPcm16k with body = WAV `data` chunk bytes via `audio::wav::pcm_data_range`, filename `audio.pcm`; `other` for WavFile with whole file, filename `audio.wav`, mime `audio/wav`), `language_code` only if non-empty, `tag_audio_events` `"true"/"false"`, `timestamps_granularity=none`; header `xi-api-key`. Stream the file (no full read into memory). Timeouts: connect 15 s; total `max(120 s, 2 × duration + 60 s)`. Response JSON `{text, language_code?}`; empty/whitespace `text` → `Content` ("empty transcript").
- [x] **Step 1:** Tests: `sends_expected_fields_and_header_raw_pcm` (wiremock asserts path `/v1/speech-to-text`, header `xi-api-key: k`, body contains `pcm_s16le_16`, `language_code`, `none`, and NOT the bytes `RIFF`); `wav_mode_sends_whole_file_with_other`; `empty_language_omits_field`; `parses_text_and_language`; `http_401_is_config`; `http_429_is_retryable`; `empty_text_is_content_error`; `elevenlabs_200_without_text_is_content_error` (also non-JSON body → Content).
- [x] **Step 2–4:** FAIL → implement → PASS. Task 12's `pcm_data_range` is needed here: if Task 12 is not done yet, implement `pcm_data_range` first as part of this task in `src/audio/wav.rs` with its own test `pcm_data_range_finds_data_chunk` (Task 12 then reuses it). **Step 5:** Commit `Add ElevenLabs transcriber with raw PCM and WAV upload`.

---

### Task 9: Destination sink (HTTP adapter + factory) — ✅ done: `e67e262`, `862a623` on `feat/core`

**Files:** Create `src/sink/mod.rs`, `src/sink/http.rs`; Test `tests/sink.rs`

**Interfaces — Consumes:** Tasks 5, 5A, 7. **Produces:**
```rust
#[async_trait] pub trait Sink: Send + Sync { async fn deliver(&self, p:&Payload) -> Result<(), StageError>; }
pub struct HttpSink;   // serves every DestinationKind in v1 ("POST body, 2xx = success")
impl HttpSink { pub fn new(url: String, format: PayloadFormat, auth: AuthMode, secret: Option<String>) -> Self }
pub fn build_sink(d: &Destination, secrets: &dyn SecretStore) -> Result<Arc<dyn Sink>, StageError> // THE factory: one match on kind (all → HttpSink in v1); missing URL / required secret → StageError{class: Config}
// carried from Task 7 review: add `payload::test_payload(source:&str, now: DateTime<FixedOffset>) -> Payload` (test: Some(true), fresh v7 id, placeholder text) — the ONE test-payload builder used by `destinations test` (Task 15) and Plan 2's Test button; an empty HMAC secret → Config
#[async_trait] pub trait SinkResolver: Send + Sync { async fn sink_for(&self, id:&DestinationId) -> Result<Arc<dyn Sink>, StageError>; } // unknown id → Config
pub struct SettingsSinkResolver; // reads the current Settings + SecretStore and calls build_sink
// added in review: SettingsSinkResolver::new(settings_path: PathBuf, secrets: Arc<dyn SecretStore>) — pass settings::settings_path(); loads settings fresh per call;
// Hmac with no/empty secret = unsigned (signature optional per spec); HeaderToken secret required + validated once (validate_auth); reserved/hop-by-hop header names refused;
// crate-private http_client::build (connect 15 s, redirects never followed) shared with ElevenLabs; StageError::config(stage, detail)
```
Body = `encode(d.payload_format, p)`. Headers: `Content-Type: application/json; charset=utf-8`, `Idempotency-Key: <payload.id>`; auth headers from ONE match on `AuthMode`: `Hmac` with secret → `X-ScribeHook-Timestamp` + `X-ScribeHook-Signature: sign(...)` over the exact bytes sent; `HeaderToken{header}` → `<header>: <secret>`; `None` → nothing. Timeouts: connect 15 s, total 30 s. Redirects: disabled, so a POST is never silently turned into a GET; a 3xx is `Config` (Task 5 table: the URL needs fixing). Success = any 2xx. Never log the URL beyond its host.
- [x] **Step 1:** Tests (wiremock): `posts_json_with_idempotency_key`; `signature_matches_body` (recompute with `sign` from received body + timestamp header); `no_signature_headers_without_secret`; `header_token_sent`; `status_mapping` (204→Ok, 404→Config, 503→Retryable, 301→Config); `factory_missing_url_is_config`; `resolver_unknown_destination_is_config`; `make_and_zapier_presets_send_identical_body`.
- [x] **Step 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add HTTP destination sink with preset-driven auth and a single factory`.

---

### Task 10: Retention policy + archive — ✅ done: `67a2d63`, `558e92a`, `80d4751`, `4b2477b`, `6ba7985` on `feat/core`

**Files:** Create `src/retention.rs`, `src/archive.rs`; Test `tests/retention.rs`, `tests/archive.rs`

**Interfaces — Produces:**
```rust
// retention.rs — the single policy table of spec §6.2a lives here
pub struct ArchiveEntry { pub dir: PathBuf, pub delivered_at: DateTime<Utc> }
pub fn expired_archive_entries(entries:&[ArchiveEntry], now:DateTime<Utc>, max_days:u32, max_entries:u32) -> Vec<PathBuf>
   // older than max_days (if >0) UNION oldest beyond max_entries (if >0); whichever limit triggers first
pub fn overdue_failed(jobs:&[Job], now:DateTime<Utc>, days:u32) -> Vec<JobId> // Failed and first_failure_at older than days
// archive.rs
pub fn archive_job(store:&JobStore, job:&Job, payload:&Payload, archive_root:&Path) -> io::Result<PathBuf>
   // → <root>\YYYY-MM\<YYYY-MM-DD_HH-mm-ss>_<id>\ {audio.wav, transcript.txt (UTF-8), meta.json (payload + delivered_at + sample_rate)}
   // same volume: rename; else copy + size check + remove source
pub fn list_entries(archive_root:&Path) -> io::Result<Vec<ArchiveEntry>>  // delivered_at read from meta.json
pub fn delete_entries(paths:&[PathBuf]) -> io::Result<()>
// added in review: retention consts FAILED_REMINDER_DAYS=7, LOG_RETENTION_DAYS=14 (Task 15 init_logging uses the const); ArchiveEntry: Ord by (delivered_at, dir);
// archive consts TRANSCRIPT_FILE, META_FILE; archive_job requires Delivered + delivered_at + payload.id == job.id (else InvalidInput);
// a failed archive leaves the job in jobs\ (retry next cleanup); an interrupted cross-volume move is resumed (dest job.json = completion marker);
// a foreign existing dest → AlreadyExists, untouched; list_entries skips/warns on unreadable or foreign items; delete_entries refuses non-archive-shaped
// paths (checks month dir + entry name only → pass only paths from list_entries); fs_move copy builds in `.<name>.partial`, pub(crate) retire_source.
```
- [x] **Step 1:** Tests: `days_limit_only` (max_entries 0); `entries_limit_only` (max_days 0, 5 entries limit 3 → 2 oldest); `whichever_first` (10 entries aged 40,35,31,20,15,10,5,4,3,2 days: max_days 30 + max_entries 8 → {40,35,31}; max_days 30 + max_entries 5 → {40,35,31,20,15}); `both_zero_keeps_all`; `overdue_failed_only_failed_state`; `archive_layout_and_contents` (tempdir; transcript.txt equals text bytes; meta.json parses; job dir gone); `list_entries_reads_delivered_at`.
- [x] **Step 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add retention policy and archive`.

---

### Task 11: Pipeline worker — ✅ done: `f70d152`, `96f71e2`, `5e04484`, `d44122d`, `8c78b26`, `e0df7dd`, `46b4410` on `feat/core`

**Files:** Create `src/pipeline.rs`, `src/clock.rs`; Test `tests/pipeline.rs` (wiremock for both services)

**Interfaces — Consumes:** Tasks 5–10. **Produces:**
```rust
pub trait Clock: Send + Sync { fn now(&self) -> DateTime<Utc>; }  pub struct SystemClock; // + test FakeClock
pub enum WorkerEvent { Delivered{id:JobId}, Retrying{id:JobId, at:DateTime<Utc>}, Failed{id:JobId, class:FailureClass}, QueueChanged{pending:usize, failed:usize}, ArchiveError{id:JobId} }
pub struct WorkerDeps { pub store: JobStore, pub transcriber: Arc<dyn Transcriber>, pub sinks: Arc<dyn SinkResolver>, pub source: String,
                        pub archive_root: Option<PathBuf>, pub clock: Arc<dyn Clock>, pub events: tokio::sync::mpsc::UnboundedSender<WorkerEvent> }
pub struct Worker { deps: WorkerDeps }
impl Worker {
  pub fn new(deps: WorkerDeps) -> Self;
  pub fn resume(&mut self) -> io::Result<usize>;                 // Recording → Recorded (repair WAV, duration from file); Delivered left over → retry archive
  pub async fn run_once(&mut self) -> Option<JobId>;             // oldest job with state Recorded|Transcribed and next_attempt_at <= now
  pub fn requeue_config_failures(&mut self) -> io::Result<usize>; // Failed/Config → back to Recorded or Transcribed, attempts=0, first_failure_at=None
  pub fn retry_failed(&mut self, id: Option<JobId>) -> io::Result<usize>; // manual "Ponów" (one or all)
  pub fn next_due_at(&self) -> Option<DateTime<Utc>>;
}
// added in review: the worker is the single queue owner — enqueue(job: Job) -> io::Result<()> (Recorded only, new id), jobs(&self) -> &[Job],
// reconfigure(transcriber, archive_root) after a settings save (then requeue_config_failures), retry_archives(&mut self) -> usize;
// resume() ONCE at startup before any recording; run_once → Some(id) when a due job was attempted (any outcome), None when nothing due;
// idle = run_once None && next_due_at None; memory-authoritative (failed save → dirty, re-saved; never spins); 24 h give-up per job (per stage, plus 3 failures past it, since the code analysis S-1 in Plan 2);
// ArchiveSettings::{effective_dir, root}; fs_move::{is_leftover_name, sweep_leftovers} (pub(crate)); JobStore::root(); FakeClock is a pub test helper.
```
Rules: Recorded → transcribe → save Transcribed (transcript persisted) → deliver → Delivered → archive (or remove); on archive error keep `Delivered` + `ArchiveError`. Failure: Retryable → attempts+1, set `first_failure_at` if None, `next_attempt_at = now + next_delay(attempts)`, unless `is_exhausted` → Failed/Exhausted; Config → Failed/Config; Content → Failed/Content. Retrying delivery never re-calls the transcriber. One job at a time, FIFO. Delivery uses `sinks.sink_for(&job.destination_id)` — the job's own destination, not the currently active one (§6.4a); a resolver error is handled like any other `StageError`.
- [x] **Step 1:** Tests: `happy_path_delivers_and_archives`; `happy_path_without_archive_removes_job`; `webhook_500_then_ok_does_not_retranscribe` (transcriber mock expects exactly 1 call); `retry_schedule_applied` (FakeClock; next_attempt_at = now+10 s then +30 s); `job_due_after_sleep_runs_immediately` (FakeClock jumps 5 h past next_attempt_at → run_once processes it); `exhausted_moves_to_failed`; `config_error_then_requeue_after_settings_fix`; `content_error_is_terminal_until_manual_retry`; `fifo_order`; `resume_turns_recording_into_recorded_and_repairs_wav`; `job_keeps_its_destination_after_switch` (job created for A, active switched to B → delivered to A); `deleted_destination_fails_config_then_requeues`.
- [x] **Step 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add durable pipeline worker with retries and resume`.

---

### Task 12: Audio DSP + crash-safe WAV — ✅ done: `2500285`, `599ff5e` on `feat/core`

**Files:** Create `src/audio/mod.rs`, `src/audio/dsp.rs`, `src/audio/wav.rs`; Test `tests/audio_dsp.rs`, `tests/wav.rs`

**Interfaces — Produces:**
```rust
pub fn downmix(interleaved:&[f32], channels:u16) -> Vec<f32>      // average of channels
pub struct Resampler; impl Resampler { pub fn new(in_rate:u32, out_rate:u32) -> io::Result<Self>; pub fn process(&mut self, mono:&[f32]) -> Vec<f32>; pub fn flush(&mut self) -> Vec<f32>; } // passthrough when equal
pub struct WavSink; impl WavSink {
  pub fn create(path:&Path, sample_rate:u32) -> io::Result<Self>;  // 16-bit mono PCM (hound)
  pub fn write(&mut self, mono:&[f32]) -> io::Result<()>;          // clamp + convert; header flushed at least every 1 s of audio
  pub fn duration_ms(&self) -> u64;                                // samples written so far (Task 14 limit/events)
  pub fn finish(self) -> io::Result<u64>;                          // returns duration_ms
}
pub fn repair_wav(path:&Path) -> io::Result<u64>        // rewrite RIFF/data sizes from file length; returns duration_ms
pub fn pcm_data_range(path:&Path) -> io::Result<(u64,u64)> // (offset, len) of the `data` chunk, parsed, not assumed 44
// added in review: no panics on bad input (zero rate → InvalidInput, downmix(_,0) → empty); Resampler::flush is terminal → new Resampler per recording;
// WavSink::create flushes the header immediately (crash in the first second stays repairable); data size 0 / 0xFFFFFFFF = to EOF; pcm_data_range len is even
```
- [x] **Step 1:** Tests: `downmix_stereo`; `resample_48k_to_16k_length` (1 s sine → 16000 ± 32 samples after flush); `resample_suppresses_alias` (12 kHz sine at 48 kHz → 16 kHz output RMS < 0.01 of input RMS); `downmix_and_resample_44100_stereo_to_16k` (1 s → 16000 ± 32 samples); `wav_roundtrip_duration` (2.5 s at 16 kHz → finish() == 2500); `repair_wav_fixes_sizes_after_truncated_header` (write 1.2 s, drop without finish/flush header, corrupt size fields → repair → hound opens it, duration 1200 ± 70 ms); `pcm_data_range_finds_data_chunk` (incl. a WAV with an extra `LIST` chunk before `data`).
- [x] **Step 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add downmix, anti-alias resampling and crash-safe WAV writer`.

---

### Task 13: Microphone selection + device enumeration — ✅ done: `c8427df`, `daf996e` on `feat/core`

**Files:** Create `src/audio/select.rs`, `src/audio/devices.rs`; Test `tests/select.rs`

**Interfaces — Produces:**
```rust
pub struct DeviceInfo { pub id: String, pub name: String }
pub fn list_input_devices() -> Result<Vec<DeviceInfo>, AudioError>   // wasapi, active capture endpoints
pub enum Selection { Use(DeviceInfo), NoPreferred { connected: Vec<(DeviceInfo, MicGroup)> } }
pub fn select_device(mics:&[MicEntry], connected:&[DeviceInfo]) -> Selection
   // first Preferred (Vec order) that is connected; otherwise NoPreferred listing every connected device with its group (unknown id → Neutral). Neutral/Blocked never selected.
pub fn merge_known(mics:&mut Vec<MicEntry>, connected:&[DeviceInfo]) // add unseen devices as Neutral; refresh last_name; never reorder/remove
// added in review: AudioError (audio/mod.rs, #[non_exhaustive], Clone+Eq, codes): DeviceNotFound, Backend{op:&'static str, code:i32 HRESULT} — Task 14 adds
// variants (keep Clone+Eq) and reuses pub(super) devices::{hresult, backend, backend_code}; enumeration on a scoped MTA thread (balanced deinitialize);
// match by id only; duplicate id → first entry/occurrence wins (both in mics and connected); empty name = unreadable (UI fallback label).
```
- [x] **Step 1:** Tests: `first_connected_preferred_wins` (pref [A,B], connected [B,C] → B); `blocked_never_used`; `neutral_never_auto_used` (only neutral connected → NoPreferred with group Neutral); `unknown_device_reported_neutral`; `merge_adds_new_as_neutral_and_updates_names`; `list_devices_smoke` `#[ignore]` (real hardware).
- [x] **Step 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add microphone groups selection and WASAPI enumeration`.

---

### Task 14: Recorder thread — ✅ done: `dc97cad`, `fcc858d`, `5f4f18f`, `abd432e` on `feat/core`

**Files:** Create `src/audio/recorder.rs`, `src/audio/capture.rs`; Test `tests/recorder.rs`

**Interfaces — Consumes:** Tasks 12–13. **Produces:**
```rust
pub trait CaptureSource: Send { fn open(&mut self, device_id:&str) -> Result<(), AudioError>; fn start(&mut self) -> Result<CaptureFormat, AudioError>;
  fn read(&mut self, out:&mut Vec<f32>) -> Result<ReadOutcome, AudioError>; fn stop(&mut self); }
pub struct CaptureFormat { pub sample_rate:u32, pub channels:u16 }
pub enum ReadOutcome { Data, Empty, DeviceLost }
pub struct WasapiSource;            // real; open() pre-initialises the client (strategy per Task 0 findings)
pub enum RecorderCommand { Prepare{device_id:String}, Start{path:PathBuf, quality:Quality, max_duration:Duration, block_bytes:u64}, Stop, Discard }
pub enum RecorderEvent { Live{device_name:String}, Stopped{duration_ms:u64}, DeviceLost{duration_ms:u64}, LimitReached{duration_ms:u64}, DiskBlocked{duration_ms:u64}, Error(AudioError) }
pub struct RecorderHandle { pub fn send(&self, c:RecorderCommand); pub fn events(&self) -> &crossbeam_channel::Receiver<RecorderEvent> }
pub fn spawn_recorder(source: Box<dyn CaptureSource>) -> RecorderHandle  // own thread, COM initialised on it
// added in review: RecorderOptions{free_bytes, disk_check_interval} + spawn_recorder_with; CaptureSource::device_name(); consts START_WATCHDOG, DISK_CHECK_INTERVAL;
// events also Prepared{device_name} (after immediate or deferred Prepare) and Interrupted{duration_ms, error} (read/write/finish failure, audio kept);
// CONTRACT: duration_ms == 0 ⇔ no WAV kept; plain Error ⇔ nothing kept (prepare/start/NotPrepared/MicNotResponding/watchdog re-open);
// DeviceLost / read failure (also during the Stop drain) ⇒ new Prepare needed; Prepare while recording is deferred; Start failure leaves no WAV
// (caller removes its job dir); RecorderHandle::drop finishes the recording and joins (drop off the UI thread); WasapiSource must not be opened
// before handover; AudioError += MicNotResponding, NotPrepared, Io{op, kind}; WavSink::samples(). 200 ms capture buffer — Task 15 measures latency.
```
**Disk guard** (spec §6.8a, "a recording in progress is stopped automatically, saved and goes to the queue"): while recording, the recorder checks `disk::free_bytes(path)` every `DISK_CHECK_INTERVAL = 5 s` (through an injectable `fn(&Path)->io::Result<u64>` so tests can fake it); `free < block_bytes` → finish, keep the WAV, emit `DiskBlocked{duration_ms}`. An `Err` from `free_bytes` never stops the recording (log a warning code and continue). The *pre-start* refusal ("a new recording does not start") belongs to the app orchestrator (Plan 2) and to Task 15's CLI `record`, both via `disk::evaluate`.
`Live` is emitted when the first non-empty buffer has been written (widget turns red then). `Discard` deletes the WAV. `DeviceLost`/`LimitReached` finish and keep the WAV.
**Start watchdog** (from Task 0 note: in ~2/150 starts no audio arrived although the stream start returned OK): the recorder remembers `device_id` from `Prepare`; if no non-empty buffer arrives within `START_WATCHDOG = 500 ms` of `Start`, it calls `stop()`, `open(device_id)` again (`open` must release any previous client), `start()`, and waits another 500 ms; if still nothing → `Error(AudioError::MicNotResponding)` and the empty WAV is deleted. `Live` is only sent after real data. Prepared clients are reused between recordings (`stop` + reset), per the Task 0 note.
- [x] **Step 1:** Tests with a `FakeSource` (44.1 kHz stereo sine, optional "lose device after N reads"): `start_emits_live_then_stop_writes_wav` (duration ≈ real elapsed ± 150 ms, file at 16 kHz); `discard_deletes_file`; `device_lost_keeps_partial_wav`; `limit_reached_stops_automatically` (max_duration 300 ms); `watchdog_reinitialises_when_first_start_gives_no_data` (FakeSource returns `Empty` for 700 ms after the first `start`, data after re-open → `Live`, `open` called twice); `watchdog_gives_up_with_mic_not_responding` (never data → `Error(MicNotResponding)` after ≈ 1 s, no WAV left). `disk_guard_stops_and_keeps_wav` (fake free_bytes drops below block_bytes → `DiskBlocked`, WAV kept); `disk_probe_error_does_not_stop` (fake free_bytes returns Err → recording continues until `Stop`). Real-mic check goes to Task 15's manual checklist.
- [x] **Step 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add recorder thread with live, stop, discard and device-loss handling`.

---

### Task 15: Logging + developer CLI + manual end-to-end — ✅ done: `0065223`, `abbe79e`, `e76f14e`, `0a7b033`, `78b8fb2`, `1c2dc29`, `d2461f7` on `feat/core` (manual hardware run of `docs/manual-checks.md`: steps 1–8 ✅ 2026-12-18, steps 9–17 pending — user)

**Files:** Create `src/logging.rs`, `crates/scribehook-dev/Cargo.toml`, `crates/scribehook-dev/src/main.rs`, `docs/manual-checks.md`; Test `tests/logging.rs`

**Interfaces — Produces:**
```rust
pub fn init_logging(dir:&Path) -> tracing_appender::non_blocking::WorkerGuard // daily rolling, keep 14 files, English
pub fn mask_url(url:&str) -> String  // "https://hook.eu2.make.com/abc?x=1" → "https://hook.eu2.make.com/…"
```
CLI `scribehook-dev` subcommands: `devices` (list with group from settings), `secret set <elevenlabs-api-key | destination-url <id> | destination-secret <id>>` (value read from stdin, never argv; names mapped in one table next to `SecretKey::account()`), `destinations list | add <generic|make|zapier|n8n> <id> <name> | use <id> | test <id>` (`test` sends a payload with `"test": true` to that destination), `validate` (prints Problem codes + severity), `record <seconds>` (uses select_device + recorder, creates job), `run` (resume + run_once until queue idle, printing WorkerEvents), `archive-cleanup`.
// added in review: init_logging(dir) -> io::Result<WorkerGuard> (RUST_LOG override, else default_filter()); init_logging_with(dir, filter); default_filter();
// DEFAULT_FILTER = "warn,scribehook=info,wasapi=off" (prefix match covers every scribehook_* crate); paths::{work_dir_in, archive_dir_in, log_dir_in, default_log_dir};
// Settings::effective_work_dir(); secrets::{SERVICE, DEV_SERVICE}, SecretKey::{NAMES, from_name, name}; CLI default credential service = ScribeHook-dev,
// global --data-root/--secret-service, extra `devices prefer <index>`, `secret delete`, `run --retry-failed` (requeue_config_failures after resume; exit 1 when failed remain).
- [x] **Step 1:** Tests: `mask_url_keeps_scheme_and_host_only`; `log_never_contains_secret` (init into tempdir, log a StageError whose detail was built by the transcriber from a 401 — assert the API key string does not appear in the file).
- [x] **Step 2–4:** FAIL → implement → PASS.
- [ ] **Step 5:** *(checklist written ✅; the hardware/network run is the user's — steps 1–8 ✅ 2026-12-18, 9–17 pending; results in docs/manual-checks.md)* Write `docs/manual-checks.md` (kept for Plan 2 too) and run it: a real USB microphone: `record 5` → `run` with the user's real key and a local test webhook (`python -I` one-shot server) → transcript arrives, Polish text intact, job gone, archive entry present; repeat with a second destination (`destinations add make …`, `use`) and confirm a job queued before the switch still goes to the first; unplug mic during `record 20` → partial WAV delivered; disconnect network → `run` shows Retrying, reconnect → Delivered; kill the CLI during `record` → next `run` resumes the job.
- [x] **Step 6:** Commit `Add logging, developer CLI and manual end-to-end checklist`.

---

## After Plan 1

Write **Plan 2 – desktop app** from spec §6.6–6.9 and §6.8b using Task 0's findings: tray + hotkey + widget, main/settings window (mic groups with live level, quality, thresholds, archive, flags, language PL/EN/System), no-preferred-mic dialog, low-disk dialogs, destinations page (list, add from a preset — Generic/Make/Zapier/n8n —, set active, "Test" button, URL + auth secret fields stored in Credential Manager), window position persistence, autostart, single instance, notifications, i18n module with compile-time-complete PL/EN tables.

**At the end (user requirement 2026-12-18, spec §8a):** the last task of Plan 2 adds GitHub Actions — `ci.yml` (fmt, clippy, tests on `windows-latest`) and `release.yml` (tag `vX.Y.Z` must equal the workspace version → `--release` build with static CRT → `ScribeHook-X.Y.Z-windows-x64.zip` + `.sha256` → GitHub Release with CHANGELOG notes) — plus `CHANGELOG.md`, and bumps the workspace version to **1.0.0** for the first release once the manual checks pass. Plan 1 does not change the version (stays `0.1.0`).
