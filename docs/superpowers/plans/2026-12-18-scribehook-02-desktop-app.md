# ScribeHook – Plan 2: desktop app

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Turn the headless core from Plan 1 into the Windows desktop app of spec §6.6–6.9 and §6.8b: global hotkey, tray, focus-free widget, settings/main window, missing-microphone and low-disk windows, notifications, autostart, single instance, PL/EN UI. Finish with CI and release workflows and the first public release, `1.0.0` (§8a).

**Architecture:** A new binary crate, `crates/scribehook-app` (exe `scribehook.exe`, `windows_subsystem = "windows"`). Following the spike (`docs/spikes/2026-12-18-ui-spike.md`), **egui draws and Win32 decides visibility**. eframe (glow) owns the UI thread: the root viewport is the main/settings window, and the widget and dialogs are deferred viewports. All app logic sits in a **controller thread** that owns a pure state machine (`Controller::handle(Input) -> Vec<Effect>`), the `RecorderHandle` and the `JobStore` for new recordings. The **pipeline host** is a tokio thread that owns the `Worker`. The UI thread reads one shared `UiSnapshot` and sends `UiCommand`s. It never blocks on audio, disk or network. A main-thread Win32 timer applies tray updates, because `TrayIcon` is `!Send`. Nothing in the app depends on eframe running frames while its windows are hidden (spike quirk 2).

**Tech Stack:** everything from Plan 1, plus eframe/egui ≥ 0.38 (glow), tray-icon ≥ 0.28 (muda), global-hotkey, windows 0.62 (Win32 + WinRT toasts), raw-window-handle, rfd (native folder picker), winresource (icon + manifest at build time).

**Spec:** `docs/superpowers/specs/2026-12-18-scribehook-rust-design.md` (§x.y below). **Spike:** `docs/spikes/2026-12-18-ui-spike.md` (quirks 1–10, workaround sketches 1–4).

## Global Constraints

- Every Plan 1 global constraint still holds: pinned toolchain 1.100.1; secrets only in Credential Manager (service `ScribeHook` in the app, never `ScribeHook-dev`); no secrets and no transcript text in logs; English logs and docs; core returns codes, never sentences; one table per mapping; one active destination; a recording is never lost.
- App data root: `settings::data_root()` (`%LOCALAPPDATA%\ScribeHook`). The app never reads or writes `ScribeHook-dev`. The dev CLI keeps its own root.
- **Visibility rule (spike):** show and hide windows only through Win32 `ShowWindow` (`SW_SHOWNOACTIVATE` for the widget and for dialogs opened by the hotkey; `SW_SHOW` + foreground for windows the user asked for). Never use `ViewportCommand::Visible`. Avoid egui viewport commands that change window flags on the widget.
- **The widget never takes focus** (§2 anti-goal): `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED`, no `WS_EX_APPWINDOW`, `WM_MOUSEACTIVATE → MA_NOACTIVATE`, and a style guard on `WM_STYLECHANGING`. The widget is dragged by a manual move loop (`SetWindowPos … SWP_NOACTIVATE`), never `StartDrag` (spike manual check 3 failed).
- **No modal error windows** (§2 anti-goal): errors go to notifications, the tray state and the Status tab. Confirmations happen only for user-initiated deletes and for quitting with work pending, and they are in-window egui dialogs, not system message boxes.
- **No hardcoded colors** in UI code: every color comes from `theme::Theme` (§10.1 groundwork).
- **No hardcoded user-facing strings** in UI code: every text comes from `i18n` (a missing translation is a compile error, §6.8b).
- The UI thread never blocks: no Credential Manager, disk walk, WASAPI or HTTP call runs inside an egui frame. These go to the controller, the pipeline host, or a short-lived worker thread whose result is put into the snapshot.
- Repo rules (user): atomic commits; **no Claude attribution of any kind** in commits/PRs; base and merge on `main`; mark each task "🔄 in progress on `<branch>`" when started and "✅ done: `<hash>` on `<branch>`" when finished; after each task run the five parallel Sonnet reviewers (correctness, dedup, integration, style, goal-drift) and fix real findings; no personal, OS or machine data in code, tests or docs.

## Review Focus

1. Hotkey pressed twice quickly (during `Preparing`/`Starting`) → exactly one recording and one job, the second press is queued as "stop after live" → test `double_hotkey_during_start_creates_one_job` (Task 7).
2. Discard → the recorder deletes the WAV and emits **no event**, so the controller removes the job dir itself and enqueues nothing → test `discard_removes_job_and_enqueues_nothing` (Task 7).
3. Quit (tray or ✕ with close-to-tray off) while `● REC` → the recording is finished and enqueued (or left `Recording` for `resume`) before exit, never discarded → test `quit_while_live_stops_and_keeps_audio` (Task 7) + manual check.
4. "Test ElevenLabs" recording → never a job, never archived, never sent to a webhook, file gone after the test (success, error or cancel) → test `test_recording_is_deleted_and_never_enqueued` (Task 14).
5. Language switch → every visible text (tray menu, tooltip, widget, windows) changes without restart; a missing translation does not compile → `i18n` exhaustive matches + test `language_switch_relabels_tray_menu` (Task 10).
6. Widget focus → typing in Notepad continues while the hotkey shows the widget, while its buttons are clicked and **while it is dragged** → manual checks D1–D3 (Task 21).

---

### Task 1: App crate skeleton + re-check the spike quirks on current crates — ✅ done: `275c79d`, `3ca16a2`, `178aac3`, `f24ef4e`, `a3ca519` on `feat/desktop`

**Files:**
- Create: `crates/scribehook-app/Cargo.toml` (bin `scribehook`), `build.rs` (winresource: icon + manifest; the icon is **drawn by `build.rs` into `OUT_DIR`**, so no binary art is committed), `res/app.manifest` (PerMonitorV2 DPI awareness, `asInvoker`, Common Controls v6), `src/main.rs`, `src/probe.rs` (dev-only `--probe`)
- Modify: root `Cargo.toml` (member; `windows` moved to `[workspace.dependencies]`, used by core and app), `crates/scribehook-core/Cargo.toml`, `Cargo.lock` (additions only)
- Modify: `docs/spikes/2026-12-18-ui-spike.md` → append section "Re-check on eframe 0.38"
- Deviations agreed in review: `scribehook-core` is added as a dependency by the first task that uses it (Task 4), and `raw-window-handle` by Task 6, so the crate has no unused dependencies. Quirk 6 is not re-measured (Plan 2 uses whole-window alpha by design).

- [x] **Step 1:** Add the crate with `#![windows_subsystem = "windows"]` (release only: `cfg_attr(not(debug_assertions), …)`, so debug builds keep a console for logs). Depend on `scribehook-core`, eframe (glow, default_fonts, **no** wgpu), tray-icon, global-hotkey, windows 0.62 (features added per task), raw-window-handle. Use the newest versions that build on 1.100.1 and pin them in `Cargo.lock`.
- [x] **Step 2:** Port the spike's minimal loop into the new crate, behind a dev-only flag `--probe` (removed in Task 19): tray (builds; no menu needed for the checks), hotkey Ctrl+Alt+R, root window hidden at start, deferred widget viewport. Re-check quirks 2–7 **on the new versions** and write down which still apply: (2) frames while all windows are hidden, and whether `App::logic` runs then; (3) the `GWL_EXSTYLE` rewrite; (4) `WS_EX_APPWINDOW`; (5) `with_active(false)`; (6) per-pixel transparency; (7) the root shown after the first frame, and whether `with_visible(false)` is honoured. Also record how to get each viewport's HWND (root: `raw-window-handle` from `eframe::Frame`; deferred: whether a handle is available, otherwise `EnumWindows` by PID + a fixed internal title).
- [x] **Step 3:** Append the results to the spike note as a table (quirk → still needed yes/no → workaround kept). The tasks below keep every workaround unless this step proved it unnecessary.
- [x] **Step 4:** `cargo build -p scribehook-app --release` → one `scribehook.exe` with the icon. Check that the manifest is embedded (`mt.exe -inputresource` or Explorer → Properties). `cargo clippy --workspace --all-targets -- -D warnings` clean. *(Done: 6.6 MB exe; manifest text `PerMonitorV2` + `asInvoker` found in the binary; FileDescription/ProductName "ScribeHook"; the extracted icon has a red centre and transparent corners.)*
- [x] **Step 5:** Commits `Add desktop app crate with manifest, generated icon and a quirk probe`, `Spike note: re-check of UI quirks on eframe 0.38`, plus the review fixes.

---

### Task 2: Core additions the app needs (queue management, archive cleanup, settings fields) — ✅ done: `8234348`, `1d2f04b`, `4e356ab`, `2b0bb0b` on `feat/desktop`

**Files:** Modify `crates/scribehook-core/src/pipeline.rs`, `archive.rs`, `settings.rs`, `crates/scribehook-dev/src/commands/archive.rs` (reuse); Test `tests/pipeline.rs`, `tests/archive.rs`, `tests/settings.rs`

**Interfaces — Produces:**
```rust
// pipeline.rs
pub struct QueueSummary { pub pending: usize, pub failed: usize, pub retrying: usize, pub oldest_failed_at: Option<DateTime<Utc>> }
impl Worker {
  pub fn summary(&self) -> QueueSummary;                              // derived from jobs(); the ONE place that counts states
  pub fn delete_failed(&mut self, id: Option<JobId>) -> io::Result<usize>; // §6.2a manual "Delete": only Failed jobs; None = all Failed; emits QueueChanged
  pub fn relocate(&mut self, to: &Path) -> io::Result<()>;            // §6.8a: moves the whole queue (all states) via JobStore::relocate; idle = between worker calls (the host serialises them; since the code analysis S-2 a Relocate aborts a running stage);
                                                                      // the CALLER guarantees no recording is in progress and retargets its own JobStore afterwards
  pub fn store_root(&self) -> &Path;
}
// archive.rs
pub fn cleanup(root: &Path, now: DateTime<Utc>, max_days: u32, max_entries: u32) -> io::Result<usize> // list_entries → expired_archive_entries → delete_entries; THE cleanup the CLI and the app call
pub fn total_bytes(root: &Path) -> io::Result<u64>                    // for the low-space notification (§6.8a "gives the archive size")
// settings.rs (additive fields, serde default, schema_version stays 1)
pub const WIN_WIDGET: &str = "widget"; pub const WIN_MAIN: &str = "main"; pub const WIN_MISSING_MIC: &str = "missing_mic"; // keys of Settings::windows
pub enum MainTab { Status, Microphones, Transcription, Destinations, Storage, General } // default Status
// Settings gains: `main_tab: MainTab`
```
- [x] **Step 1: Failing tests:** `summary_counts_states` (one job in each state); `delete_failed_one_and_all` (deletes only Failed, keeps Recorded; dirs gone; count returned); a non-Failed id gives `Ok(0)` and leaves the job untouched (folded into the previous test); `delete_all_failed_keeps_other_jobs`; `relocate_moves_queue_and_keeps_processing` (Failed, retrying and queued jobs all move; processing continues in the new root); `archive_cleanup_applies_both_limits` (reuses the `whichever_first` fixture); `archive_cleanup_of_missing_root_is_zero`; `archive_total_bytes_sums_entries`; `old_settings_without_main_tab_default_to_status`; `main_tab_roundtrips_as_snake_case`; `window_keys_are_distinct`.
- [x] **Step 2–4:** FAIL → implement → PASS. Switch `scribehook-dev archive-cleanup` to `archive::cleanup` (no logic left in the CLI).
- [x] **Step 5:** Commit `Add queue summary, failed-job deletion, relocation and archive cleanup to core` (and `Add main window tab to settings` separately if the diff is not small).

---

### Task 3: Live input level + device change watcher (core) — ✅ done: `a5421e5`, `532686c` on `feat/desktop` (`device_watcher_smoke` pending a hand replug)

**Files:** Create `crates/scribehook-core/src/audio/level.rs`, `src/audio/watch.rs`; Modify `audio/mod.rs`, `audio/devices.rs` (shared `with_mta` helper); Test `tests/level.rs`, `tests/watch.rs`

**Interfaces — Produces:**
```rust
// level.rs — settings "live level" (§6.1); runs ONLY while the Microphones tab is visible
pub const FLOOR_DBFS: f32 = -96.0; pub const PEAK_HOLD: Duration = 300 ms;
pub fn peak_dbfs(samples: &[f32]) -> f32                    // 20·log10(max |s|); silence → FLOOR_DBFS, non-finite samples skipped, never NaN/-inf
pub struct LevelMonitor;                                     // own MTA thread, one shared-mode capture client per device
impl LevelMonitor {
  pub fn start(device_ids: Vec<String>) -> Self;            // returns at once (devices open on the thread); fixed device list; failures report None
  pub fn levels(&self) -> HashMap<String, Option<f32>>;     // held peak per id; None = still opening or lost; no packet for 1 s → floor
}                                                            // Drop stops all streams and joins: the mic is idle again
// watch.rs — §6.1 "audio client opened at start and on device change"
pub enum DeviceChange { Added(String), Removed(String), DefaultChanged, StateChanged(String) } // ids only; DefaultChanged is capture-only,
                                                             // the others include render endpoints; one plug yields several events
pub struct DeviceWatcher;                                    // IMMNotificationClient registered on its own MTA thread
impl DeviceWatcher { pub fn start(tx: crossbeam_channel::Sender<DeviceChange>) -> Result<Self, AudioError>; } // Drop unregisters;
                                                             // callbacks use try_send (never block the audio thread): pass an unbounded channel
```
The monitor never shares the recorder's prepared client: it opens its own shared-mode clients (shared mode allows this). Starting a recording does not stop the monitor, but the Microphones tab is hidden during recording anyway (settings are not shown while the hotkey flow runs).
- [x] **Step 1:** Tests: `peak_dbfs_full_scale_is_zero` (±1.0 → 0.0); `peak_dbfs_half_is_minus_6` (±0.5 → −6.02 ± 0.01); `peak_dbfs_silence_is_floor` (zeros and empty → −96.0); `peak_dbfs_ignores_non_finite` (NaN/±inf skipped; all-NaN → floor); `level_monitor_with_no_devices_reports_nothing`; `level_monitor_unknown_device_reports_none`; `device_watcher_starts_and_stops` (in `tests/watch.rs`). `level_monitor_smoke` and `device_watcher_smoke` `#[ignore]` (real hardware: at least one mic shows a level; unplug/replug → any `DeviceChange` within 15 s).
- [x] **Step 2–4:** FAIL → implement (reuse `devices::{backend, backend_code}`; COM through the shared `devices::with_mta`, which `list_input_devices` uses too) → PASS; run the ignored smokes once by hand.
- [x] **Step 5:** Commit `Add live input level monitor and device change watcher`.

---

### Task 4: i18n module (PL/EN, compile-time complete) — ✅ done: `58b1727`, `c9b3a4c` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/i18n/mod.rs`, `i18n/en.rs`, `i18n/pl.rs`; Test unit tests in `i18n/mod.rs`

**Interfaces — Produces:**
```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Lang { En, Pl }
pub fn resolve(choice: UiLanguage, system_ui_lang_id: u16) -> Lang   // System → Pl when PRIMARYLANGID == LANG_POLISH (0x15), else En
pub fn system_ui_lang_id() -> u16                                      // GetUserDefaultUILanguage
#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum T {   // T and T::ALL generated together by the keys! macro
                                                         { /* every fixed UI text: tray items, tabs, buttons, labels, widget states … */ }
impl T { pub const ALL: &'static [T]; }
pub fn t(lang: Lang, key: T) -> &'static str                           // delegates to a `Catalog` trait implemented per language (en.rs, pl.rs);
                                                                       // every method is an exhaustive `match` with no `_` arm
// parameterised messages: one fn per core code family, exhaustive over the core enum (no `_` arm)
pub fn problem(lang: Lang, p: &Problem) -> String                     // e.g. WarnNotAboveBlock{warn,block} → sizes formatted
pub fn stage_error(lang: Lang, e: &StageError) -> String              // class + stage + http status; never `detail` verbatim beyond a short code
pub fn failure(lang: Lang, f: FailureClass) -> &'static str
pub fn audio_error(lang: Lang, e: &AudioError) -> String              // one documented `other =>` arm: AudioError is #[non_exhaustive]
pub fn mic_group(lang: Lang, g: MicGroup) -> &'static str; pub fn job_state(lang: Lang, s: JobState) -> &'static str;
pub fn queue_summary(lang: Lang, pending: usize, failed: usize) -> String // "Queue (N pending, M errors)", singular "1 error"
pub fn format_bytes(lang: Lang, bytes: u64) -> String                 // decimal units (1 GB = 10^9), "1,9 GB" for Pl, "1.9 GB" for En; unit chosen after rounding
pub fn format_duration(secs: u64) -> String                           // "mm:ss", "h:mm:ss" ≥ 1 h
```
Language is passed explicitly (no global). A change in settings swaps the `Lang` in the snapshot. Every frame and the tray relabel read it.
- [x] **Step 1:** Tests: `resolve_table` (System + 0x0415 → Pl; System + 0x0409 → En; Pl/En explicit ignore system); `every_key_non_empty_in_both` (iterates `T::ALL`); (`ALL` completeness: guaranteed by the `keys!` macro, no test needed); `languages_differ_for_most_keys`; `problem_list_is_complete` (a reminder match over `Problem`); `problem_messages_cover_every_variant_and_fill_params` (the `WarnNotAboveBlock` text contains both formatted sizes); `format_bytes_decimal` (1_900_000_000 → "1.9 GB" / "1,9 GB"; 500_000_000 → "500 MB"); `format_duration_cases` (5 → "00:05", 3725 → "1:02:05"); `stage_error_shows_stage_class_and_status_but_not_detail`; `audio_errors_are_translated`; `queue_summary_has_counts`. Deps added here: `scribehook-core` and the `windows` feature `Win32_Globalization`; `mod i18n` carries `#[allow(dead_code)]` until its first consumer (Task 9 removes it).
- [x] **Step 2–4:** Implemented together with the tests (a FAIL run was not observed) → PASS.
- [x] **Step 5:** Commit `Add PL/EN i18n with compile-time complete tables`.

---

### Task 5: Theme tokens — ✅ done: `ef6e4c7`, `da1d9cd` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/theme.rs` (since Task 19a: `theme/mod.rs` + `theme/palettes.rs`); Test unit tests

**Interfaces — Produces:**
```rust
pub struct Theme { pub background, surface, text, muted_text, accent, recording, busy, success, warning, error, border: egui::Color32, pub widget_alpha: u8 } // §10.1 tokens;
                                                       // warning (amber) is apart from busy (yellow) so the tray's Processing and Warning icons differ
impl Theme { pub fn default_dark() -> Self; pub fn status_colors(&self) -> [Color32; 5]; pub fn visuals(&self) -> egui::Visuals;
             pub fn apply(&self, ctx: &egui::Context); } // maps tokens onto egui::Visuals (shared by all viewports); selection text = background on accent
pub const MIN_STATUS_DISTANCE: f32 = 60.0; pub fn srgb_distance(a: Color32, b: Color32) -> f32;
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 // WCAG relative luminance
```
- [x] **Step 1:** Tests: `text_colors_meet_wcag_aa_contrast` (text and muted text on background and surface, selection text on accent: ≥ 4.5); `status_colors_pairwise_distinct` (recording/busy/success/warning/error: pairwise sRGB distance above a threshold, and each with contrast ≥ 3 against `surface`); `default_widget_alpha_matches_spike_quirk_6` (215); `contrast_ratio_extremes`; `apply_sets_the_tokens`.
- [x] **Step 2–4:** FAIL → implement → PASS. Add a grep check to the CI task later: `Color32::(from_|[A-Z]{3,})` appears under `crates/scribehook-app/src` only in `theme/` (`theme/mod.rs`, `theme/palettes.rs`; `TRANSPARENT` allowed); `build.rs` keeps its own exe-icon brand colors (documented exemption).
- [x] **Step 5:** Commit `Add semantic theme tokens with a default dark theme`.

---

### Task 6: Win32 window layer — ✅ done: `9be6cc6`, `1f2aa33` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/win/mod.rs`, `win/widget.rs`, `win/placement.rs`, `src/debounce.rs` (platform-free, so the pure controller can use it); Modify `probe.rs` (reuses `win::find_own_window`), `Cargo.toml` (`tracing`; `windows` feature `Win32_UI_Input_KeyboardAndMouse`); Test unit tests for `placement`, `debounce` and the widget grab math. Each new module carries `#[allow(dead_code)]` in `main.rs` until its first consumer.

**Interfaces — Produces:**
```rust
// win/mod.rs — the ONLY module that calls ShowWindow/SetWindowPos/SetWindowLongPtr
pub struct Hwnd(pub isize);                        // Send + Copy wrapper; ShowWindow is safe to call cross-thread
pub fn show_no_activate(h: Hwnd); pub fn hide(h: Hwnd); pub fn is_visible(h: Hwnd) -> bool;
pub fn bring_to_front(h: Hwnd);                     // restore if minimised + SetForegroundWindow; when refused, AttachThreadInput to the foreground thread for the call
pub fn find_own_window(title: &str) -> Option<Hwnd>; // EnumWindows by PID + title; titles are translated: find once, keep the handle
// win/widget.rs — spike sketches 1–2, plus the drag fix from the spike's manual check 3
pub fn prepare_widget(h: Hwnd, alpha: u8);         // ex-styles, strip APPWINDOW, layered alpha, subclass, topmost
// subclass: WM_MOUSEACTIVATE → MA_NOACTIVATE; WM_STYLECHANGING guard; manual drag:
//   WM_LBUTTONDOWN on a point the UI marked draggable (shared AtomicBool "pointer over background", set by egui each frame)
//   → SetCapture; WM_MOUSEMOVE → SetWindowPos(delta, SWP_NOACTIVATE|SWP_NOSIZE|SWP_NOZORDER); WM_LBUTTONUP/WM_CAPTURECHANGED → ReleaseCapture + report end of move
// win/placement.rs — §6.7 positions (pure parts tested)
pub struct MonitorInfo { pub id: String, pub work: Rect }       // id = device name from GetMonitorInfoW (MONITORINFOEXW.szDevice)
pub fn monitors() -> Vec<MonitorInfo>; pub fn primary_work_area() -> Rect;
pub fn restore(saved: Option<&WindowPlacement>, size: (u32, u32), monitors: &[MonitorInfo], default: Rect) -> Rect
   // saved monitor present AND the rect intersects its work area by ≥ 50 % of the window → saved; else `default`
pub fn widget_default(work: Rect, size: (u32, u32), margin: i32) -> Rect  // bottom-right of the work area
pub struct Rect { x, y, w, h: i32 } // area/intersection_area in i64 (corrupt settings cannot overflow); to_placement(monitor)
pub fn primary_monitor() -> Option<MonitorInfo>;
pub fn window_rect(h: Hwnd) -> Option<Rect>;           // GetWindowRect in screen pixels; None while minimised or maximised (as built in Task 18)
pub fn monitor_id_of(h: Hwnd) -> Option<String>;       // MonitorFromWindow(NEAREST)
pub fn current_placement(h: Hwnd) -> Option<WindowPlacement>; pub fn set_rect(h: Hwnd, r: Rect, resize: bool); // SWP_NOACTIVATE|NOZORDER
// win/widget.rs extras: set_alpha (re-applied after a theme change), show (no-activate + topmost), hide (also clears the drag flag),
//   set_drag_allowed, take_move_ended; the subclass is detected by GWLP_WNDPROC (a reused handle value is still subclassed),
//   the drag grab point is a fraction of the window size (crossing to another DPI resizes the window)
// debounce.rs
pub const SAVE_DELAY: Duration = 500 ms;
pub struct Debouncer; impl Debouncer { pub fn new(delay: Duration) -> Self; pub fn touch(&mut self, now: Instant); pub fn deadline(&self) -> Option<Instant>; pub fn due(&mut self, now: Instant) -> bool; } // fires once after the quiet period
```
- [x] **Step 1:** Tests (pure): `restore_uses_saved_on_same_monitor`; `restore_falls_back_when_monitor_gone_or_nothing_saved`; `restore_uses_requested_size_not_saved_size`; `restore_survives_corrupt_coordinates`; `rect_to_placement_and_back`; `grab_fraction_scales_with_the_window`; `primary_monitor_is_listed` (`#[ignore]`, real desktop); `restore_falls_back_when_mostly_off_screen` (49 % visible → default); `widget_default_bottom_right_inside_work_area`; `debouncer_fires_once_after_quiet_period`.
- [x] **Step 2–4:** FAIL → implement → PASS. A `#[ignore]` smoke `widget_styles_survive_show_hide_and_rewrite` creates a plain Win32 test window, calls `prepare_widget`, toggles visibility and asserts the ex-styles (as in the spike self-test).
- [x] **Step 5:** Commit `Add Win32 window layer: focus-free widget, manual drag, placement`.

---

### Task 7: Controller state machine (pure, the heart of the app) — ✅ done: `5bb871f`, `0c2734e`, `6038dbc` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/controller/mod.rs`, `controller/state.rs`; Test `crates/scribehook-app/tests/controller.rs` (+ `src/lib.rs` exposing testable modules; the binary stays thin)

**Interfaces — Consumes:** core `select_device`, `disk::{evaluate, block_threshold}`, `RecorderEvent`, `validate::has_errors`. **Produces:**
```rust
pub enum RecPhase { Idle, Checking { stop_requested: bool }, Preparing { stop_requested: bool, device: String }, Starting { stop_requested: bool }, Live { since: Instant, device_name: String }, Finishing, Saved { until: Instant } }
pub enum Input {
  Hotkey, WidgetStop, WidgetDiscard, Quit,
  Recorder(RecorderEvent),
  DeviceChanged, DevicesListed(Vec<DeviceInfo>),
  FreeBytes(u64), SettingsApplied(Box<Settings>, Vec<Problem>),
  MissingMicClosed,                             // every close path of that window
  Tick,                                         // sent when next_deadline() is reached; `now` comes with handle()
}
pub enum Notice { ConfigIncomplete, DiskLow, MicLost, LimitReached, DiskFull, RecordingInterrupted(AudioError), RecordingFailed(AudioError) }
pub enum Effect {
  ShowWidget, HideWidget, RepaintWidget,
  Recorder(RecorderCommand),
  CreateJob { device_name: String },            // executed by the controller runtime: JobStore::create, then Recorder(Start{…})
  CompleteJob(RecorderEvent),                   // complete_recording → Some(job) → PipelineCommand::Enqueue
  RemoveJob,                                    // Discard and failed Start: the job dir goes (recorder emits no event on Discard)
  ShowMissingMic { connected: Vec<(DeviceInfo, MicGroup)> }, FocusMissingMic,
  ShowDiskBlocked, OpenSettings { tab: MainTab },
  Notify(Notice),                               // Notice = code enum, translated by the UI (i18n)
  ListDevices, CheckFreeSpace,
  Exit,
}
pub struct Controller { /* phase, settings, problems, pending quit, … */ }
impl Controller { pub fn new(settings: Settings, problems: Vec<Problem>) -> Self; pub fn handle(&mut self, now: Instant, input: Input) -> Vec<Effect>; pub fn phase(&self) -> &RecPhase;
                  pub fn settings(&self) -> &Settings /* the one copy: Start parameters */; pub fn next_deadline(&self) -> Option<Instant>; }
// RecPhase::is_idle_or_saved(), has_job() (Starting | Live | Finishing)
```
Rules (spec §6.1, §6.7, §6.8a):
- `Hotkey` in `Idle`: config errors (`has_errors`) → `OpenSettings{Status}` + `Notify(ConfigIncomplete)`, no recording. Otherwise `CheckFreeSpace` → `FreeBytes`: Block → `ShowDiskBlocked`; Warn → `Notify(DiskLow)` and go on → `ListDevices` → `DevicesListed`: `NoPreferred` → `ShowMissingMic`, `Use(d)` → `ShowWidget` ("Starting…"; only now, so a refusal never flashes the widget) → `Preparing{device}` and `Recorder(Prepare)` unless that device is already prepared with nothing in flight (then straight to `CreateJob`). The hotkey first enters `Checking`, so a second hotkey during the checks only sets `stop_requested`. Every `Prepare` sent is queued; `Prepared`/`Error` answer the oldest, and only the answer for the device `Preparing` waits for (with nothing newer in flight) advances it. A hotkey while "Saved" is shown starts the next note at once (no second `ShowWidget`).
- `Hotkey` while idle and the missing-mic window is open → `FocusMissingMic` (never a second window); a running recording is always stopped first.
- `Hotkey` or `WidgetStop` in `Preparing`/`Starting` → remember `stop_requested`; after `Live` the controller stops immediately (a record of ≥ 1 packet is kept). In `Live` → `Recorder(Stop)`, `Finishing`.
- `WidgetDiscard` in `Starting`/`Live` → `Recorder(Discard)` + `RemoveJob` + `HideWidget` (no `CompleteJob`: Discard emits no event).
- Recorder endings → `CompleteJob(ev)`; `DeviceLost`/`LimitReached`/`DiskBlocked`/`Interrupted` also `Notify(…)`; then `Saved{until: now+SAVED_SHOWN}` → `Tick` past `until` → `HideWidget`, `Idle`; an ending with `duration_ms == 0` (`complete_recording` removes the job) hides at once instead. Notices: `MicLost`, `LimitReached`, `DiskFull`, `RecordingInterrupted(e)`. `Error(e)` in `Starting` (a failed Start) → `RemoveJob` + `Notify(RecordingFailed(e))` + `HideWidget`; in `Preparing` for the awaited device → the same without `RemoveJob`; in `Live`/`Finishing` it never removes the job (the ending decides). Any `Error` forgets the prepared device.
- After `DeviceLost` or an `Interrupted` read failure (not `AudioError::is_wav_write_failure`) → the next hotkey re-`Prepare`s (recorder contract); so does a prepared device missing from `DevicesListed`.
- Every raw `DeviceChange` only `touch`es a `Debouncer` (`debounce.rs`, 500 ms) in the controller runtime, which waits with `recv_timeout` until its `deadline`; `Controller::handle` stays pure. one `DeviceChanged` input is produced when it is `due`. `DeviceChanged` while `Idle` → `ListDevices` and re-`Prepare` the preferred device (§6.1 "on device change"); while recording → handled after the ending.
- `Quit` in `Live`/`Starting` → `Recorder(Stop)`, then `Exit` after the ending's `CompleteJob`; a 5 s guard `Tick` exits anyway (the `Recording` job is then recovered by `resume`).
- The controller never emits a focus-taking effect for the widget (no `bring_to_front` on the widget, by construction: `ShowWidget` maps to `show_no_activate` only).
- [x] **Step 1: Failing tests:** `hotkey_idle_with_preferred_mic_starts_recording` (effect sequence up to `Recorder(Start)` via `CreateJob`); `hotkey_live_stops`; `double_hotkey_during_start_creates_one_job`; `discard_removes_job_and_enqueues_nothing`; `no_preferred_shows_missing_mic_and_second_hotkey_focuses_it`; `disk_block_refuses_and_warn_records_with_notice`; `config_errors_open_settings_instead_of_recording`; `device_lost_keeps_audio_and_notifies`; `error_event_removes_job`; `saved_hides_after_saved_shown`; `quit_while_live_stops_and_keeps_audio`; `quit_guard_exits_after_timeout`; `device_change_while_idle_reprepares`; `reprepare_after_device_lost`. Also added: `second_recording_reuses_the_prepared_device`, `widget_stop_acts_like_hotkey`, `discard_while_preparing_…`, `settings_applied_…`, `other_endings_notify`, `prepare_error_…`, `quit_when_idle_…`, `device_change_while_recording_…`, `reprepare_after_read_failure_but_not_after_write_failure`, `widget_is_never_shown_with_focus`, and (review) `stale_prepare_answer_is_not_credited_to_another_device`, `stale_prepare_error_does_not_abort_the_current_attempt`, `failed_start_after_discard_forces_a_new_prepare`, `unplugged_prepared_device_is_prepared_again`, `error_while_live_never_removes_the_job`, `zero_length_ending_hides_instead_of_showing_saved`, `settings_are_readable_for_the_start_command`.
- [x] **Step 2–4:** FAIL → implement → PASS. (The review-fix tests were written with the fix; their FAIL run was not observed.)
- [x] **Step 5:** Commit `Add the app controller state machine`.

---

### Task 8: Controller runtime + pipeline host (threads and channels) — ✅ done: `e627c42`, `a06220e`, `f8d9736` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/runtime/mod.rs` (`join_logged`), `runtime/pipeline_host.rs`, `runtime/control.rs` (the controller thread), `runtime/snapshot.rs`; Test `crates/scribehook-app/tests/pipeline_host.rs` (wiremock as in core `tests/pipeline.rs`), `tests/runtime.rs` (controller thread with a fake capture source and a pipeline channel)

**Interfaces — Produces:**
```rust
// snapshot.rs — the ONE structure the UI reads (Arc<RwLock<UiSnapshot>>), written only by the controller thread; no transcript text in it
pub struct JobRow { id, state, created_at, duration_ms, failure, last_error, next_attempt_at, first_failure_at, destination_id }   // From<&Job>
pub enum RecPhaseView { Idle /* also Checking */, Starting /* Preparing + Starting */, Recording { since: Instant, device_name: String } /* Live */, Finishing, Saved }
pub struct UiSnapshot { pub phase: RecPhaseView, pub queue: QueueSummary, pub jobs: Vec<JobRow>, pub problems: Vec<Problem> }
// lang and hotkey_error stay on the UI thread (App.lang, App.hotkey_error): the widget, tray and notices render there and the controller needs
// neither. Later tasks add: devices: Vec<(DeviceInfo, MicGroup)> (Task 12: stored by the controller thread when it answers ListDevices),
// missing_mic (Task 16), disk + overdue_failed (Task 19, overdue from jobs' first_failure_at). RecPhaseView::is_active() = Starting | Recording.
// pipeline_host.rs — a tokio current-thread runtime on its own OS thread; owns the Worker
pub enum PipelineCommand { Enqueue(Job), RetryFailed(Option<JobId>), DeleteFailed(Option<JobId>),
  Reconfigure { transcriber: Arc<dyn Transcriber>, archive: ArchiveSettings },   // the caller builds the transcriber: the API key never enters the host
  Relocate { to: PathBuf, reply: crossbeam_channel::Sender<io::Result<()>> },    // sent only by the controller thread
  ArchiveCleanup, Shutdown }
pub struct PipelineStatus { pub summary: QueueSummary, pub jobs: Vec<JobRow>, pub store_root: PathBuf, pub events: Vec<WorkerEvent> }  // after every change
pub struct HostDeps { pub worker: WorkerDeps, pub events: UnboundedReceiver<WorkerEvent>, pub archive: ArchiveSettings, pub max_wait: Duration /* MAX_WAIT = 60 s */ }
impl PipelineHost { pub fn spawn(deps: HostDeps, on_change: impl Fn(PipelineStatus) + Send + 'static) -> Self;  // returns after resume + first status
                    pub fn send(&self, c: PipelineCommand); pub fn sender(&self) -> UnboundedSender<PipelineCommand>; pub fn shutdown(self); }  // Drop shuts down too
// loop: resume() once → requeue_config_failures() → archive cleanup → status → (spawn returns) → repeat: apply commands; run_once one job
// (commands arriving meanwhile are queued; Shutdown and Relocate abort it — the job stays queued as last saved, so a delivery may repeat:
// at-least-once); archive cleanup after a Delivered; if nothing was due sleep until min(next_due_at, next daily archive cleanup, max_wait) or a command.
// Reconfigure = worker.reconfigure(...) + requeue_config_failures() (§6.2 "saving settings resumes Failed/Config"). Retry/Delete errors are log-only:
// the next status shows the result. Relocate sends the status with the new root before the reply. Disk checks are not here: the controller thread runs them (built in Task 19).
// WorkerDeps.source is fixed for the host's life: a `source` change takes effect after a restart (Task 15 says so next to the field).
// control.rs — the controller thread: Controller + RecorderHandle + JobStore + the debounced DeviceWatcher channel
pub fn channel() -> (Sender<ControlMsg>, Receiver<ControlMsg>)   // create first: the host's on_change sends ControlMsg::Pipeline into it
pub enum ControlMsg { Input(Input), Settings { settings: Box<Settings>, problems: Vec<Problem>, transcriber: Arc<dyn Transcriber>, archive: ArchiveSettings },
                      Relocate { to: PathBuf, reply: Sender<io::Result<()>> }, Pipeline(PipelineStatus), Stop }   // no Debug: carries settings
pub enum UiEvent { Effect(Effect), Queue(Vec<WorkerEvent>) }     // delivered ON the controller thread: the UI closure only queues it
pub struct ControlDeps { settings, problems, store, recorder, device_changes, pipeline, clock, list_devices, free_bytes, snapshot, ui: Box<dyn Fn(UiEvent) + Send>, repaint }
impl ControlThread { pub fn spawn(deps: ControlDeps, channel: (Sender<ControlMsg>, Receiver<ControlMsg>)) -> Self; pub fn send(&self, m: ControlMsg);
                     pub fn sender(&self) -> Sender<ControlMsg>; pub fn join(self); }   // Drop sends Stop and joins; never join from the ui closure
// Executes Effects IN ORDER (answers such as DevicesListed/FreeBytes are queued and handled after the current list); writes the snapshot; repaints.
// Waits with crossbeam Select::ready_deadline(min(controller.next_deadline(), debouncer deadline, discard-removal retry (100 ms doubling to 60 s, 30 tries, since S-8),
// the disk schedule, the hourly overdue count)) (the last two added in Task 19) — then sends Tick with its own Instant::now() (the widget's 250 ms repaint belongs to the UI).
// Keeps no Settings copy: on CreateJob it reads controller.settings() and sends Start { path: store.audio_path(job.id), quality, max_duration,
// block_bytes: block_threshold(&s.disk.block, s.quality, s.max_recording_min) }; a failed JobStore::create is fed back as a failed start.
// RemoveJob marks the job Discarded, then removes it, retrying while the recorder still holds the WAV (resume deletes a Discarded leftover).
// ControlMsg::Settings: SettingsApplied to the controller, then Reconfigure to the pipeline (the one place a save is applied; Task 11 sends it).
// ControlMsg::Relocate: refused (ResourceBusy) unless the phase is Idle/Saved; otherwise the pipeline moves the queue and the controller's
// store points at the new root before the reply (Task 15 saves work_dir only after Ok). A failed free-space probe counts as plenty
// (the recorder still guards the disk). Sends DeviceChanged once at startup. Start order: channel → PipelineHost::spawn → recorder/watcher → ControlThread::spawn.
```
- [x] **Step 1: Failing tests:** `host_delivers_enqueued_job_and_reports_summary`; `host_reconfigure_requeues_config_failures` (401 first → Failed/Config; Reconfigure with a fixed key → Delivered); `host_delete_failed_updates_summary`; `host_relocate_moves_pending_jobs_and_new_jobs_land_in_new_root` (a job created in the reported root after the move is processed there); `host_relocate_failure_is_reported_and_keeps_the_root`; `host_shutdown_keeps_the_job_and_a_new_host_resumes_it`; `host_wakes_for_retry_without_commands` (fake clock + 20 ms `max_wait`); `host_reports_its_state_at_startup`. `tests/runtime.rs`: `hotkey_records_and_enqueues_the_job`, `discard_removes_the_job_directory`, `pipeline_status_fills_the_snapshot_and_forwards_queue_events`, `relocate_moves_new_jobs_to_the_new_folder_before_answering`, `relocate_is_refused_while_recording`, `quit_when_idle_exits_and_ends_the_thread`.
- [x] **Step 2–4:** FAIL (both test files failed to compile before the modules existed; the review-fix tests were written with the fixes) → implement → PASS. End to end with the real UI in Task 9.
- [x] **Step 5:** Commits `Add the pipeline host: the worker on its own thread, driven by commands`, `Add the controller thread that executes the controller's effects`.

---

### Task 9: First usable app — ✅ implemented: `42cd253`, `307acd5`, `d4404b5` on `feat/desktop`; Step 5 (manual) pending

**Files:** Create `crates/scribehook-app/src/app.rs` (eframe `App`), `ui/widget.rs`, `hotkey.rs`; Modify `main.rs`; Test unit tests in `hotkey.rs`

**Interfaces — Produces:**
```rust
// hotkey.rs
pub fn parse(s: &str) -> Result<global_hotkey::hotkey::HotKey, HotkeyIssue>   // "Ctrl+Alt+R"; modifiers required except F13–F24
pub fn format(h: &HotKey) -> String                                         // canonical, roundtrips with parse
pub enum HotkeyIssue { Unparsable, InUse, Unavailable }                     // shown with the problems list (i18n::hotkey_issue)
pub struct HotkeyBinding; impl HotkeyBinding { pub fn new() -> Result<Self, HotkeyIssue> /* Unavailable */; pub fn rebind(&mut self, s: &str) -> Result<(), HotkeyIssue>;
  pub fn current(&self) -> Option<HotKey>; pub fn current_id(&self) -> Arc<AtomicU32>; }   // rebind registers the new one first, then releases the old; the press handler compares ids
// A shortcut needs Ctrl, Alt or Win (Shift alone would steal a capital letter in every program); F13–F24 may stand alone. Modifiers come before the key.
// app.rs: pub fn transcriber(&Settings, &dyn SecretStore) -> Arc<dyn Transcriber> (reused by Task 11); ROOT_TITLE and widget::TITLE are internal lookup titles (win::find_own_window).
```
Startup order as built (`app::run`, then `App::new` in eframe's creation callback on the UI thread): `init_logging(default_log_dir())` (a failure only means no file log) → `load_or_recover(settings_path())` (a recovered backup and an unreadable file are only logged, the JSON error by line and column; `Notice::SettingsRecovered` comes with Task 16 and the "do not save over a file that failed to load" guard with Task 11) → `KeyringStore` → `validate` → open the `JobStore` twice on the work dir (an unusable one falls back to the default work dir; exit code 1 only if that fails too) → Task 17 adds the single-instance check at the very top and Task 16 the panic hook after logging. Planned order, kept in substance: `validate` → create the control `channel()`, spawn the pipeline host (its `on_change` sends `ControlMsg::Pipeline`; `spawn` returns after resume), the recorder (`WasapiSource`), the device watcher, then the controller thread (its `ui` closure queues `UiEvent`s for the UI thread and requests a repaint) → eframe with root hidden (Task 1 result: `with_visible(false)` or off-screen + hide on frame 1) → open settings if problems have errors (§6.6) or `!start_minimized`. As built: in `App::new` — `Theme::apply`, language, `HotkeyBinding::new` + `rebind` + `set_event_handler`, `DeviceWatcher`, `spawn_recorder(WasapiSource)`, then `ControlThread::spawn`. The root is kept or hidden once eframe has shown it (`settle_root`: by the window's state, up to 3 s, never by counting passes); it stays shown when problems have errors, the shortcut cannot be used, or `!start_minimized`. Until Task 11 the root only lists the queue, the shortcut issue and the problems; until Task 17 its ✕ sends `Input::Quit` (no tray to reopen it yet). Effects without their own window yet (`ShowMissingMic`, `FocusMissingMic`, `ShowDiskBlocked`, `Notify`) are logged by variant name only; `UiEvent::Queue` is ignored until Task 16. Known latency: `UiEvent`s are handled in `App::logic` of the hidden root, which eframe throttles to about 100 ms; the Task 10 pump keeps it running.
Widget (`ui/widget.rs`): 254×80 logical, states from `RecPhaseView`: "Starting…" (busy), `● REC mm:ss` + mic name (recording; the time counts from `Live`), busy `● REC` while the recording is finished, "Saved – processing" (success); the buttons show while `is_active()`; buttons "Stop & send" / "Discard"; colors only from `Theme`; texts only from `i18n`; repaint every 250 ms while `Live` (timer), otherwise on change. The "●" is painted as a filled circle in `recording` color (the default font may lack the glyph); `T::WidgetRec` holds only "REC". The widget calls `widget::set_drag_allowed` every frame (true only over its background) and repaints on pointer movement; `HideWidget` uses `widget::hide`, which clears the flag. This task removes `#[allow(dead_code)]` from `mod i18n` and `mod theme`, calls `theme.apply(ctx)` once at startup and passes `theme.widget_alpha` to `prepare_widget` (a later theme switch re-applies both).
- [x] **Step 1:** Tests: `parse_format_roundtrip` (`Ctrl+Alt+R`, `Ctrl+Shift+F9`, `F13`, …); `parse_rejects_missing_modifier_and_malformed_text`; `parse_ignores_case_spaces_and_modifier_order` (`ctrl + alt + r`); (review) `shift_alone_is_not_enough`, `win_key_aliases_are_one_modifier`.
- [x] **Step 2–4:** FAIL (3 failed on stubs; `shift_alone_is_not_enough` failed before the stricter rule) → implement → PASS. The app itself was smoke-started (stays up, logs a clean start).
- [ ] **Step 5:** Manual: with settings made by `scribehook-dev` **against the app root** (not recommended in general; for this check set the key, destination and preferred mic in the app's own root with `--data-root %LOCALAPPDATA%\ScribeHook --secret-service ScribeHook`), press the hotkey in Notepad → widget, speak, hotkey → delivered to the local webhook (python one-shot server from `docs/manual-checks.md`). Notepad keeps focus. If nothing happens while the main window is hidden, repeat with it open (the hidden-root throttle above).
- [x] **Step 6:** Commit `Wire hotkey, widget and controller into a working app` (hotkey module as its own commit first: `Add hotkey parsing and rebinding`).

---

### Task 10: Tray icon and menu — ✅ done: `4c8173a`, `b0a227e`, `4957dc1` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/tray.rs`, `ui/main_pump.rs` (main-thread `SetTimer` callback); Test unit tests

**From Task 9:** the pump (a main-thread `SetTimer`, 100 ms, 1 s since the code analysis S-6) only calls `ctx.request_repaint()`; tray sync and UI actions run in `App::logic`. The tray is created in `App::new` and dropped in `App::quit` before `process::exit` (exit skips destructors and would leave a ghost icon).

**Interfaces — Produces:**
```rust
pub enum TrayState { Normal, Recording, Processing, Warning, Error }  // icons drawn in code (RGBA 32×32, theme tokens), no image files
pub fn tray_state(phase: &RecPhaseView, q: &QueueSummary, disk: DiskStatus, overdue_failed: usize) -> TrayState
// RecPhaseView: Checking maps to the Idle view (widget hidden); Preparing and Starting map to Starting; the tray shows Recording only from Live.
   // Recording > Error (failed > 0 or disk Block) > Warning (disk Warn or overdue) > Processing (pending > 0) > Normal
pub enum MenuId { RecordStop, RetryAll, OpenQueueFolder, Settings, OpenLog, ResetWidget, Quit }
pub fn menu_model(lang: Lang, phase: &RecPhaseView, q: &QueueSummary) -> Vec<MenuItemModel> // labels + enabled; "Queue (N pending, M errors)" submenu
pub fn tooltip(lang: Lang, q: &QueueSummary) -> String              // "ScribeHook 1.0.0 – …", version from CARGO_PKG_VERSION, ≤ 127 UTF-16 units (TOOLTIP_MAX)
// As built: pub enum MenuItemModel { Item { id, label, enabled }, Submenu { label, items }, Separator }; MenuId::{key, from_key} (native ids);
// pub struct Tray { new(theme, model, state, tooltip) -> Result<Self, tray_icon::Error>, sync(theme, model, state, tooltip) }  // touches only what changed
// glyph.rs: pub fn draw(size, body: [u8; 4], dot: [u8; 4]) -> Vec<[u8; 4]>; win::main_pump::MainPump::start(ctx); win::open_folder(path);
// RecPhaseView::is_live() (Recording only); UiSnapshot.store_root: Option<PathBuf> (the pipeline's queue folder, follows a relocation)
```
The tray glyph and the exe icon (`build.rs`) come from **one** drawing function in a small module that `build.rs` includes with `#[path]`, so the two never diverge. The shared module takes plain `[u8; 4]` colors (a build script cannot use egui); `tray.rs` passes `Color32::to_array()` of the theme token per state: Recording = `recording`, Processing = `busy`, Warning = `warning`, Error = `error`, Normal = `muted_text`. As built: the main pump (`win/main_pump.rs`, a Win32 thread timer on the UI thread, every 1 s since S-6) only requests a pass; `App::logic` calls `sync_tray` every pass, which builds the model from the snapshot and lets `Tray::sync` apply icon, tooltip and labels that differ. The menu has one fixed structure: labels (also after a language switch) and enabled flags are set in place, never by rebuilding a menu that may be open. The icon is redrawn when its colors change, so a theme change shows even in the same state. The menu opens on a right click only (`with_menu_on_left_click(false)`; a left click would swallow the double-click). Routing: Record/Stop → `Input::Hotkey` and Quit → `Input::Quit` go straight to the controller; Retry all (`PipelineCommand::RetryFailed(None)` to the pipeline), Open queue folder (`UiSnapshot.store_root`, the default work dir before the first report), Open log, Reset widget position (default place) and Settings stay on the UI thread through a `Receiver<MenuId>`; a left double-click sends `MenuId::Settings` there (open the main window, §6.6). Disk state and overdue failures are passed as named placeholders (`Ok`, 0) until Task 19.
- [x] **Step 1:** Tests: `tray_state_follows_priority_order` (each priority pair); `menu_labels_follow_language`; `language_switch_relabels_tray_menu` (same structure, every label different); `tooltip_contains_version_and_counts_and_fits_127`; also `record_item_follows_the_phase`, `retry_all_needs_failed_jobs`, `icon_colors_follow_state_and_theme`, `menu_ids_round_trip`, glyph `dot_in_the_middle_transparent_corners`.
- [x] **Step 2–4:** FAIL → implement → PASS.
- [x] **Step 5:** Commit `Add tray icon states and translated menu`.

---

### Task 11: Main window shell — ✅ done: `180ee41`, `cbc96b1`, `5c79341`, `804c0dc` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/ui/main_window.rs`, `ui/draft.rs`; Test unit tests in `draft.rs`

**From Task 9:** `App` gains `saved: Settings`, `secrets: Arc<dyn SecretStore>` and `settings_path` (cloned in `app::run` before they are moved). A save sends `ControlMsg::Settings` with `app::transcriber(..)`. The banner merges `App.hotkey_error`; `OpenSettings` carries its tab into the window; never save over a settings file that failed to load (`run` passes a `loaded` flag); a language change repaints the widget (its closure captures `lang` when it is declared). **From Task 10:** tray Settings / double-click (`on_tray_action`) and `Effect::OpenSettings` both just call `win::bring_to_front`; replace both with one `open_main_window(tab: Option<MainTab>)` (the tray passes `None`: last tab). **As built:** `ui/draft.rs` — `Draft { settings, secrets, base }` with `new`, `base()`, `is_dirty` (ignores `main_tab` and `windows`), `revert`, `rebase(edit)` (applies one edit to saved and draft alike: last tab, window positions), `mark_saved`; `SecretEdits::{get, is_empty}`; `SecretField` (zeroized, redacted `Debug`); `apply` stores new values, writes the file, **then** deletes removed secrets (`ApplyError::{Secret, Settings, Cleanup}`; Cleanup = saved but a delete failed); `changes(&Draft) -> Applied { hotkey, language, microphones, transcription, destinations, dirs, autostart }`; `DraftSecretView` (read-only overlay so live validation sees unsaved secrets). `ui/main_window.rs` — `MainWindow { tab, draft, save_error, .. }` with `new(saved, problems, secrets, ctx)`, `draw(ui, lang, theme, hotkey_error, queue) -> Option<WindowAction::Save>`, `fresh_problems()`, `set_problems()`; pure `tab_label`, `problem_tab`, `banner` (hotkey issue = error on General). `App` keeps `secrets`, `settings_path`, `save_allowed` (false when the file exists but could not be read: Save shows `SettingsUnreadable`), and the saved copy is `main.draft.base()`. `save_settings`: keeps the working folder in use (relocation is Task 15), writes `main_tab`, reuses the live problems when current, refreshes the banner, rebinds the shortcut on `applied.hotkey`, switches language on `applied.language`, then sends `ControlMsg::Settings` (every save: the pipeline's `Reconfigure` also requeues config failures, intended). `SettingsApplied` outside Idle now waits like a device change (`settings_saved_while_recording_reprepare_at_the_end`). Known limits: the transcriber for the message is built on the UI thread (one Credential Manager read); `Applied.{microphones, transcription, destinations, dirs, autostart}` are informational until their consumers (dirs: Task 15, autostart: Task 17); the banner shows the draft's problems while the hotkey gate uses the saved ones. Tab contents and every field editor come with Tasks 12–15.

**Interfaces — Produces:**
```rust
pub struct Draft { pub settings: Settings, pub secrets: SecretEdits, base: Settings }        // edits stay in the draft until Save
pub struct SecretEdits { pub api_key: SecretField, pub urls: BTreeMap<DestinationId, SecretField>, pub auth: BTreeMap<DestinationId, SecretField> }
pub enum SecretField { Unchanged, Set(Zeroizing<String>), Clear }                          // values never shown back: masked "••••• (set)" / "(not set)"
impl Draft { pub fn is_dirty(&self) -> bool; pub fn revert(&mut self); }
pub fn apply(draft: &Draft, store: &dyn SecretStore, path: &Path) -> Result<Applied, ApplyError>
   // new secret values, then settings::save, then deletions; Applied tells the runtime what changed: hotkey, language, mic order, transcription config, dirs, autostart
```
Layout: a left tab list (`MainTab`), a top banner with **all problems at once** (§6.6), errors first, each with a "Go to" link to its tab, a Save / Revert bar. Problems are re-validated live against the draft (validation runs on a worker thread, debounced 300 ms, because it touches Credential Manager and the filesystem). Save → `apply` → the runtime gets `SettingsApplied` → pipeline `Reconfigure`, hotkey rebind, language swap, recorder re-`Prepare` if the preferred mic changed. No restart (§6.6). ✕ → hide (close-to-tray) or quit (Task 17). The last tab and the placement are persisted (Task 18).
- [x] **Step 1:** Tests: `draft_dirty_and_revert`; `apply_writes_secrets_then_settings` (MemoryStore + tempdir; a cleared field deletes the secret); `apply_failure_on_secret_leaves_settings_file_unchanged`; `applied_reports_changed_parts`; (built and review) `empty_value_deletes_the_secret`, `deletes_wait_for_the_settings_file`, `window_state_is_not_an_edit`, `rebase_changes_saved_and_draft_alike`, `draft_view_sees_unsaved_secrets`, `secret_debug_is_redacted`, `problems_point_to_the_tab_that_fixes_them`, `banner_lists_errors_first_with_their_tabs`, `every_tab_has_a_label_in_both_languages`.
- [x] **Step 2–4:** FAIL → implement → PASS.
- [x] **Step 5:** Commit `Add main window with problem banner and save flow`.

---

### Task 12: Microphones tab — ✅ done: `2ff51c6`, `0b30f3c`, `c840187`, `7c565b3`, `3e6f6fd` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/ui/tab_mics.rs`, `ui/mic_list.rs`; Test unit tests in `mic_list.rs`

**From Task 11:** before the first tab, give `MainWindow::draw` a `TabCtx<'a> { draft: &mut Draft, lang, theme, snapshot: &UiSnapshot, problems, to_control: &Sender<ControlMsg>, secrets: &Arc<dyn SecretStore> }` (pass a snapshot clone instead of only `queue`) and per-tab state fields in `MainWindow`; add `MainWindow::{on_show, on_hide}` called from `open_main_window` and the close path (the level monitor must drop on hide). The connected devices are not in `UiSnapshot`: add `devices` there (the controller thread already lists them) rather than listing on the UI thread. Persist `merge_known`'s `last_name` through the draft (it is a settings edit).

**Interfaces — Produces:**
```rust
pub struct MicRow { pub id: String, pub name: String, pub group: MicGroup, pub connected: bool, pub level_dbfs: Option<f32> }
pub fn rows(mics: &[MicEntry], connected: &[DeviceInfo]) -> Vec<MicRow>   // merge_known first; Preferred (in order) → Neutral → Blocked; disconnected shown greyed with last_name
pub fn move_up(mics: &mut Vec<MicEntry>, id: &str); pub fn move_down(mics: &mut Vec<MicEntry>, id: &str); // only among Preferred
pub fn set_group(mics: &mut Vec<MicEntry>, id: &str, g: MicGroup)           // → Preferred appends at the end of the preferred list
```
A `LevelMonitor` (Task 3) runs only while this tab is visible and the window is shown (start on enter, drop on leave/hide; on `DevicesListed` with a changed id set, drop and restart it, since its device list is fixed). A `None` level right after start means "opening": show an empty bar, not an error. The tab shows a level bar per connected device. An empty name falls back to a translated "Unnamed device" label (Task 13 contract).
**As built:** the window gets a `WindowView { lang, theme, hotkey_issue, shown, recording, queue, devices }` (copies taken under a short snapshot read lock, not a whole-snapshot clone) instead of `TabCtx`; later tabs add the fields they need (see the notes below). Per-tab state lives in `MainWindow` (`mics: MicsTab`). There is no `on_show`: the monitor starts lazily in `draw` when `shown && !recording` (`shown` = visible and not minimised, `win::is_shown`, tracked per pass in `App::track_root_visibility`, which calls `MainWindow::on_hide`). It also pauses while a recording is starting, live or saved, so the recorder has the microphones alone. A restart happens only when the sorted id set changes; a stopped monitor is dropped on a `level-stop` thread (its drop joins the capture thread). Editing the list first drops repeated ids (the first entry, which already decides the group, stays). `move_up`/`move_down` take `&mut Vec<MicEntry>`. Newly seen devices and names go into the draft and its base via `rebase` (not an edit) and reach `settings.json` with the next Save (Task 18 `persist_saved` writes them sooner). The device list in the snapshot is refreshed on every listing; a failed listing keeps the last one; it can be stale while a recording runs (`DeviceChanged` is deferred then).
- [x] **Step 1:** Tests: `rows_list_preferred_then_neutral_then_blocked_and_keep_unplugged`; `move_up_down_only_within_preferred`; `set_group_preferred_appends_last`; `unblocking_makes_neutral`.
- [x] **Step 2–4:** FAIL → implement → PASS.
- [x] **Step 5:** Commit `Add microphones tab with groups, order and live levels`.

---

### Task 13: Destinations tab — ✅ done: `0d2a832`, `540ef22`, `dbbf7aa`, `43faeeb`, `890c5c5` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/ui/tab_destinations.rs`, `ui/destination_list.rs`, `ui/secret_field.rs`; Test unit tests

**From Task 11:** deleting a destination sets `SecretField::Clear` for its `urls` and `auth` entries (only if the id exists in `draft.base()`; a destination added and deleted in one draft just drops its entries). An id with a pending `Clear` or a stored secret must not be reused by `next_free_id`.

- List of destinations (name, kind, ✔ active), "Add" → kind picker (`DestinationKind::ALL`, preset applied with `Destination::from_preset`) + name; the id is generated as a free slug (`<kind>-<n>`, validated by `DestinationId::new`). Then "Set active", "Delete" (with confirmation; refused for the active one), URL field and auth secret field (`SecretField`), auth mode selector (`None` / `Hmac` / `HeaderToken{header}`), `http://` and unexpected-host warnings live from `validate` problems.
- **Test** button: `build_sink` + `payload::test_payload(source, now)` on a worker thread → shows "OK (HTTP 2xx)" or the translated `StageError`. Uses the **saved** secrets, so the button asks to save first when the draft is dirty.
- Pure helper: `pub fn next_free_id(kind: DestinationKind, existing: &[Destination]) -> DestinationId`.
**As built:** the pure rules live in `ui/destination_list.rs` (like `mic_list.rs`): `next_free_id(kind, existing, reserved: impl Fn(&DestinationId) -> bool)`, `add` (reserves ids with a stored secret, a pending edit, or an unreadable store) and `delete` (refuses the active one; `Clear` for saved ids, dropped edits for new ones). The shared masked field and the per-key "is it stored" cache are `ui/secret_field.rs` (`secret_field`, `StoredSecrets`; asked again after every save attempt via `MainWindow::secrets_written`, errors never cached; egui's undo snapshots of the field are cleared every frame so no plain copy of a secret stays in egui memory). Secret edits are only kept when they differ from `Unchanged` (looking at a destination is not an edit). The destination problems are listed at the top of the tab (validation covers the active destination only, so other destinations show no live URL warnings). The delete confirmation names the queued recordings addressed to that destination (`WindowView::waiting`, counted from the snapshot's jobs): they fail (Config) until deleted on the Status tab. Test uses the saved destination and secrets and is disabled while any edit is unsaved; it runs `sink::send_test` (core, shared with the dev CLI) on a `destination-test` thread with its own runtime (app tokio feature `net`); a thread that ends without an answer counts as failed. Success shows "Delivered (HTTP 2xx)".
**From the code analysis (2026-12-19, C-2):** `next_free_id` became `new_id`: a new id is `<kind>-` and 8 random hex digits (`DestinationId::with_random_suffix`), never the first free number, so a deleted destination's id never comes back to receive its old failed jobs. `Worker::requeue_config_failures` takes the destinations the settings hold and leaves the configuration failures of deleted ones failed (`HostDeps::destinations`, `PipelineCommand::Reconfigure { destinations }`).
- [x] **Step 1:** Tests: `new_ids_are_random_so_a_deleted_id_never_comes_back` and `new_id_skips_reserved_ids` (first `next_free_id_skips_taken_and_reserved_ids`, `make-1` taken → `make-2`; see the C-2 note); `deleting_the_active_destination_is_refused`; `add_uses_the_kind_presets_and_keeps_the_active_destination`; `ids_with_stored_or_pending_secrets_are_reserved` (first `add_skips_ids_with_stored_or_pending_secrets`); `deleting_a_saved_destination_clears_its_secrets`; `deleting_a_new_destination_drops_its_edits`; `test_message_is_delivered_to_the_saved_url`; `test_without_a_saved_url_is_a_config_error`; `a_test_thread_that_ends_without_an_answer_counts_as_failed`; `looking_at_a_secret_is_not_an_edit`; `delete_confirmation_counts_waiting_jobs_with_polish_plurals`.
- [x] **Step 2–4:** FAIL → implement → PASS.
- [x] **Step 5:** Commit `Add destinations tab with presets and a test button`.

---

### Task 14: Transcription tab + "Test ElevenLabs" — ✅ done: `740a07b`, `95306a3`, `792dbd5`, `39de02b`, `dd0fc2e`, `5449894` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/ui/tab_transcription.rs`, `runtime/test_transcription.rs`; Test `crates/scribehook-app/tests/test_transcription.rs` (wiremock + FakeSource)

**From Task 12:** the UI thread has no `RecorderHandle` (the controller thread owns it). Run the test as a `ControlMsg::TestTranscription { quality, secs, reply }` handled on the controller thread, which refuses it while recording (`TestBusy`) and blocks a recording while it runs; the tab polls the reply. Add the reply channel and progress to `WindowView` or keep them in the tab state.

**From Task 13:** the API key field is `secret_field` with `MainWindow::stored` (`SecretKey::ElevenLabsApiKey`), edited through a helper like `edit_secret` so viewing is not an edit.

- Fields: API key (`SecretField`), transcription language (empty = autodetect), model id, tag audio events, quality (16/24/48 kHz) with the trade-off text of §6.1 (from i18n), max recording length.
- **Test ElevenLabs** (§6.6, §6.2a): records ~5 s with the preferred microphone into a **temp file outside the work dir** (`tempfile` in `%TEMP%`), transcribes with `ElevenLabs::new(ElevenLabsConfig::from_settings(&saved, key))`, shows the text in the tab, then deletes the file. It never creates a job, never archives, never sends to a webhook. Cancel or error → the file is deleted as well. It is refused while a real recording runs (and the hotkey is refused while a test runs: the controller sees `Input::TestBusy(bool)`).
```rust
pub async fn run_test(recorder: &RecorderHandle, transcriber: &dyn Transcriber, quality: Quality, secs: u64, cancel: CancellationToken) -> Result<Transcript, TestError>
```
**As built:** no `run_test` function: the control loop is a synchronous `select`, so awaiting the recorder there would block it. Instead the tab sends `ControlMsg::TestTranscription(TestRequest { transcriber, quality, secs, reply })` (and `ControlMsg::CancelTest`); the controller thread drives a `TestRecording` (`runtime/test_transcription.rs`): `begin` makes a `tempfile::TempDir` (`scribehook-test-*` in `%TEMP%`) and a `RecorderCommand::Start` with no disk guard, `on_recorder` routes the recorder's events to the test (`Prepared` still goes to the controller), and the upload runs on a `transcription-test` thread with its own runtime, raced against a `tokio::sync::Notify` cancel. Progress comes back as `TestEvent::{Recording, Transcribing, Done(Result<String, TestError>)}`; the folder is deleted before `Done` on every path. The controller sees `Input::TestStarted` and `Input::TestEnded { reprepare }` instead of `TestBusy(bool)`: a test that lost the microphone must make the controller prepare it again. `Controller::test_refusal()` refuses a test while a recording runs (`Busy`; the `Saved` look counts as free) or when no microphone is prepared (`NoMicrophone`); device changes and saved settings wait for the test's end, and the hotkey is ignored (logged, no notice) while it records. `UiSnapshot.testing` disables the tray's Record item meanwhile. At exit the test is discarded and its upload cancelled; the folder may outlive a quick exit (the WAV is still open), so Task 19 sweeps leftovers. The test uses the **saved** settings and the **stored** key (`app::transcriber`, `app::stored_api_key`), so the button is disabled while the draft has unsaved edits (`SaveBeforeTest`), like the destinations' Test; a missing key shows `Problem::ApiKeyMissing`. Tests live in `tests/runtime.rs` (a fake transcriber with the plan's three test names, a split cancel test, and `test_recording_deleted_when_elevenlabs_refuses_the_key`: the real client against a wiremock 401) and `tests/controller.rs`; each checks that the whole temporary folder is gone and that nothing reached the pipeline or `jobs/`. Both Test buttons share `runtime::test_runtime` and `runtime::no_answer`.
- [x] **Step 1:** Tests: `test_recording_is_deleted_and_never_enqueued` (FakeSource + wiremock: after the call the temp file is gone, the work dir is empty, the webhook mock got 0 requests); `test_recording_deleted_on_transcription_error` (401); `test_recording_deleted_on_cancel`.
- [x] **Step 2–4:** FAIL → implement → PASS.
- [x] **Step 5:** Commit `Add transcription tab and a throwaway ElevenLabs test`.

---

### Task 15: Storage, General and Status tabs — ✅ done: `5adedfc`, `b0397d4`, `effd7d5`, `9827e5d`, `2b372ae`, `97061fa` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/ui/tab_storage.rs`, `ui/tab_general.rs`, `ui/tab_status.rs`; Test unit tests for pure helpers

**From Task 11:** `save_settings` currently pins `work_dir` to the saved value. Replace that with the relocation flow: when the draft's `work_dir` differs, send `ControlMsg::Relocate` first (non-blocking for the UI: keep the save pending and poll the reply in `App::logic`), run `apply` only after Ok; on `ResourceBusy` show "will move after the recording" and retry when idle. The Status tab adds the recent errors (§6.6). Settings read by the UI (`close_to_tray`, `notify_on_success`, …) come from `main.draft.base()`.

**From Task 12:** extend `WindowView` with `problems`, `to_control: &Sender<ControlMsg>` (Relocate) and the pipeline sender (`Option<&UnboundedSender<PipelineCommand>>`: Retry / Delete), and copy `jobs` from the snapshot only while the Status tab is shown. The archive list does **not** go into `UiSnapshot` (it is paged and can be large): fetch a page on demand through a pipeline command.

**From Task 13:** the Status tab must let the user delete (or retry) jobs whose destination was deleted: they fail as Config and are requeued on every save (`requeue_config_failures`), so Delete is their way out. The delete confirmation already points there.

**From Task 14:** show `Problem::ApiKeyMissing` (and other transcription problems) inline on the Transcription tab once `WindowView` carries `problems`.

- **Storage** (§6.8a): work folder and archive folder (rfd folder picker, `FsProbe` warnings shown live), archive on/off, max days / max entries (0 = no limit, warning when both are 0), warning threshold, block mode (fixed / from limit) with the **computed block value shown live** (`block_threshold`), "Open folder" buttons. Changing the work folder: saved immediately into settings only after the pipeline host reports `Relocate` OK. The move is refused while the controller is recording (`Starting`/`Live`/`Finishing`: "will move after the recording" and a retry when the controller is `Idle`); pending jobs do not block it (§6.8a idle = no recording and no worker call in progress). After the move the controller retargets its `JobStore`.
- **General** (§6.6): UI language (English / Polski / System), hotkey field ("press the combination" capture: the next key chord with a modifier is captured via egui input events, Esc cancels; text edit as fallback), start with Windows, start minimized, close = minimize to tray, notify on success, failed reminder days, `source`, About (version).
- **Status** (§6.2a): queue rows (state, time, duration, translated error, next retry), per-row **Retry** / **Delete** (Failed only; confirmation each), **Retry all**, **Delete all failed (N)** with the count in the confirmation; archive list (paged, newest first) with **Delete** and **Clear archive (N)**, archive size; "Open log", "Open working folder".
```rust
pub fn confirm_text(lang: Lang, action: ConfirmAction) -> String   // ConfirmAction::{DeleteFailed{n}, ClearArchive{n}, DeleteOne, QuitWithWork{pending, recording}}
```
**As built:** shared `ui/widgets.rs`: `tab_problems` (a tab lists its own problems above its fields; Destinations, Transcription and Storage use it) and `confirm` (Yes/No). **Storage** is a stateless `tab_storage::draw` returning `StorageAction::CancelMove`; `block_value_label` formats core's `block_threshold` with `i18n::format_bytes`; thresholds are edited in decimal MB. The folder picker is `win::pick_folder` (the shell's `IFileOpenDialog` through the `windows` crate, feature `Win32_System_Com`) instead of rfd: one dialog did not justify a second Windows binding crate and its build time. Folder warnings come from the live validation (`tab_problems`). The move flow lives in `App`: `Relocation::{Moving, AfterRecording}`; a save whose effective working folder differs from the one the queue runs from (`App::queue_root`: the snapshot's `store_root`, so a startup fallback or an earlier unsaved move counts) sends `ControlMsg::Relocate` (polled every `MOVE_POLL`) and writes the settings (`finish_save`) only after Ok; if that write then fails, `App::unsaved_move` keeps Save enabled until a save succeeds (a Revert followed by Save moves the queue back); `ResourceBusy` waits and is resent while the snapshot phase is Idle or Saved, at most every `MOVE_RETRY` (1 s); the tab can cancel a waiting move; Save and Revert are disabled meanwhile, other fields stay editable and are saved with the move; a folder that is not writable or is on a network drive is refused before anything moves (`T::WorkDirRejected`, checked again on Save because the live validation may lag the last edit), except an unchanged saved folder, which saves the rest and leaves the queue where it runs. A new archive folder does not move the existing archive (old notes stay where they are). The "both limits 0" warning is `Problem::ArchiveUnbounded` from the live validation, shown by `tab_problems`; `NoLimitHint` only explains 0. Number fields name their unit in the label (no per-number suffix, so no "1 days"). **General** is `GeneralTab`: the press-the-combination field reads egui key events through the pure `captured(modifiers, key)` (canonical `hotkey::format` text, only what `hotkey::parse` accepts); egui does not report the Win key, so Win shortcuts are typed; the shortcut registered now is taken by Windows before egui sees it, so it cannot be captured again (it toggles recording); leaving the tab ends a capture. `source` reaches the pipeline worker only at startup (`Reconfigure` does not carry it), so its hint says a change takes effect after a restart. `autostart`, `close_to_tray`, `start_minimized`, `notify_on_success` and `failed_reminder_days` are only saved here; Tasks 16, 17 and 19 use them. **Status** is `StatusTab`: queue rows from `JobRow` (local time, length, state, a Problem column with the failure class and the translated last stage error, the next attempt), Retry and Delete per failed row, Retry all, Delete all failed (N); only deletions are confirmed (§6.2a), retries are not. The "recent errors" of §6.6 are the Problem column. `StatusAction` goes back to `App` (`WindowAction::Status`, instead of a pipeline sender in `WindowView`), which reuses the tray's paths (Retry all, Open folder, Open log); `jobs` are copied every frame (a short list; copying them only while the Status tab is shown left its first frame empty). "Delete all failed (N)" sends `DeleteFailed(None)`: a failure that arrives between the click and Yes is deleted too (accepted). The archive is read and deleted on a short-lived `archive` thread (not through the pipeline host, which can be busy with an upload for minutes), newest first, `PAGE` = 20, read again when the tab is opened, after a deletion and on Refresh; Clear deletes exactly the entries listed (the count confirmed). i18n: `ConfirmAction` (with `DeleteArchived`; `QuitWithWork` is ready for Task 17), `archive_summary`, and one Polish `plural` helper.
- [x] **Step 1:** Tests: `confirm_texts_include_counts` (both languages); `block_value_shown_matches_core` (the label helper uses `block_threshold`, not its own math).
- [x] **Step 2–4:** FAIL → implement → PASS.
- [x] **Step 5:** Commits: one per tab (`Add storage tab …`, `Add general tab …`, `Add status tab …`).

---

### Task 16: Dialog windows, notifications, panic hook — ✅ done: `52c34af`, `ea72ca4`, `fca6a82`, `e7a9c9e` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/ui/missing_mic.rs`, `ui/disk_blocked.rs`, `notify.rs`, `panic.rs`; Test unit tests in `notify.rs`

**From Task 9:** dialogs get fixed internal titles for `win::find_own_window` and draw their translated caption in egui; a small `WinSlot { title, hwnd }` (find once, forget on close) serves the widget and the dialogs. The panic hook needs a late-bound sender (`OnceLock`) set in `App::new`. `run` passes `recovered` into `Startup` for `Notice::SettingsRecovered`, and a fallback to the default working folder becomes a notice too. **From Task 10:** for the balloon fallback build the tray with `with_guid(..)` and add a `Tray::balloon(title, body)` (`Shell_NotifyIconW(NIM_MODIFY, NIF_INFO | NIF_GUID)` on `TrayIcon::window_handle()`); `UiEvent::Queue` is still ignored in `App::on_ui_event`.

**From Task 12:** the missing-microphone dialog must not go stale: when `on_devices` finds a preferred microphone (after a device change or after mic groups are saved) while `missing_mic_open` is set, clear the flag and emit `Effect::CloseMissingMic`; otherwise the hotkey only refocuses a dialog the user already resolved. Test: `missing_mic_dialog_closes_when_a_preferred_mic_appears` (dialog open → `SettingsApplied` + `DevicesListed` with a preferred mic → flag cleared, close effect). Its "Microphone settings" button opens the Microphones tab via `open_main_window`.

**From Task 14:** the hotkey (and tray Record, which is disabled) stays silently ignored while a transcription test records: the tab shows the test's progress, so no `Notice` is added for it.

**From Task 15:** the disk-blocked window's "Open working folder" can reuse `App::on_tray_action(MenuId::OpenQueueFolder)`; `ui::widgets::confirm` is the Yes/No used in tabs (the Status and Webhooks tabs later moved to `confirm_in_place`: "Delete?", No and Yes in place of their Delete buttons, the full question on hover). `notify_on_success` comes from `main.draft.base()` on the UI thread.

- **Missing microphone** (§6.1): its own deferred viewport, shown with `show_no_activate` when opened by the hotkey (the user is typing elsewhere). Text, connected devices with their group, buttons **"Microphone settings"** (`OpenSettings{Microphones}` + bring the main window to the front) and **"Close"**. One instance; the hotkey focuses it (Task 7). The position is remembered (`WIN_MISSING_MIC`) from Task 18.
- **Disk blocked** (§6.8a): the same pattern; text with the free space and the block value, **"Open working folder"**, **"Close"**.
- **Notifications** (§6.7): Windows toast through WinRT (`windows` crate: `ToastNotificationManager::CreateToastNotifierWithId`), with an AppUserModelID registered per user under `HKCU\Software\Classes\AppUserModelId\ScribeHook` (DisplayName + icon path). If toasts fail (old build, policy), use a tray balloon (`Shell_NotifyIconW` `NIF_INFO`) and log once. Success notices only when `notify_on_success`. The low-space notice includes the archive size and an "Open archive" action (§6.8a). The failed reminder appears once per day while `overdue_failed > 0` (§6.2).
```rust
pub enum Notice { Delivered, Failed(FailureClass), Retrying, DeviceLost, LimitReached, DiskBlockedStopped, DiskLow { archive_bytes: u64 }, FailedOverdue { n: usize }, RecordingInterrupted(AudioError), RecordingFailed(AudioError), ConfigIncomplete, SettingsRecovered, Panic }
// the superset: impl From<controller::Notice> maps MicLost→DeviceLost, DiskFull→DiskBlockedStopped, RecordingInterrupted→RecordingInterrupted;
// the runtime fills DiskLow's archive_bytes. Delivered/Failed/Retrying come from UiEvent::Queue (the pipeline's events, forwarded by the controller thread), FailedOverdue and SettingsRecovered from
// housekeeping and startup. Every close path of the missing-mic window (Close, "Microphone settings", Esc, title-bar ✕) sends Input::MissingMicClosed,
// or the hotkey only ever focuses that window.
pub fn render(lang: Lang, n: &Notice) -> (String, String) // title, body — no transcript text, ever
pub fn should_show(n: &Notice, notify_on_success: bool) -> bool
```
- **Panic hook** (§6.8): log the panic (message + location, no payload values that might hold transcript text: the payload goes through the logging privacy filter), show `Notice::Panic`, then default behaviour. Jobs on disk survive by design.
- [x] **Step 1:** Tests: `success_notice_respects_flag`; `notices_never_contain_transcript` (render every `Notice` with a job whose transcript is a sentinel string → not present); `render_covers_every_notice_in_both_languages`.
- [x] **Step 2–4:** FAIL → implement → PASS.
- [x] **Step 5:** Commits: `Add missing-microphone and disk-blocked windows`, `Add toast notifications with tray balloon fallback`, `Add panic hook that logs and notifies`.

**As built:** dialogs are immediate viewports drawn by `App::draw_dialogs` from `ui` (state stays on the UI thread), held in `Dialog<C> { content, hwnd, focus }`; `logic` sends `ViewportCommand::RequestPaintWhileHidden` to the root while one is open, because eframe skips `ui` while the root is hidden (the app in the tray). A dialog is built hidden and not activated (`dialog_builder`); `Dialog::place` finds it by its translated caption (`T::MissingMicTitle`, `T::DiskBlockedTitle`) and shows it with `show_no_activate`, or brings it to the front when `focus` is set. New effects: `Effect::CloseMissingMic` (a preferred microphone appeared; the controller already cleared its flag) and `Effect::ShowDiskBlocked { free, block }`; a second `ShowDiskBlocked` updates the open window and focuses it. The `Notice` enum has no `Retrying` (a retry never notifies: the tray shows it, and offline a notice per retry would never stop) and adds `ArchiveFailed` (§6.8a archiving warning) and `WorkDirFallback`; `Notice::from_worker` maps pipeline events, `From<controller::Notice>` the controller's; texts live in the catalogs (`Catalog::notice`), `notify::render` forwards. The `Notifier` thread (`notify`) registers the AppUserModelID (`HKCU\Software\Classes\AppUserModelId\ScribeHook`, `DisplayName` only: no `IconUri` until an icon file ships), fills `DiskLow`'s archive size with `archive::total_bytes` and adds an "Open archive" button (a `file:` URI, protocol activation, so it works after the app has closed), and shows toasts until one fails, tray balloons from then on (logged once; `Ok` from the toast API does not mean it was seen: Focus Assist and disabled notifications are the user's choice). The balloon target is found by probing tray-icon's ids 1..=32 on `TrayIcon::window_handle()` with an empty `NIM_MODIFY`, not `with_guid` (a GUID ties the icon to one exe path; a moved exe would lose its icon); this relies on tray-icon's per-window numbering. `App::quit` drains the notifier for up to `NOTIFY_DRAIN` (2 s) before the tray goes. The panic hook logs the thread and location only, never the message (an `unwrap`/`expect` can quote a path, a response or note text), tells the user once per run on the panicking thread (`TOLD`; the process may end before another thread would), then runs the default hook; it is armed by `panic::arm` (statics `TARGET`, `LANG` instead of a late-bound sender), which also registers the app id. The Panic text says the app may stop working, not that it closed (a helper-thread panic does not end the process). Startup notices (`SettingsRecovered`, `WorkDirFallback`) travel in `Startup.notices`. Window positions are Task 18.

---

### Task 17: Single instance, autostart, close and quit semantics — ✅ done: `cb8cf97`, `26496d1`, `6675b90`, `b067e6b` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/instance.rs`, `autostart.rs`; Modify `app.rs`; Test unit tests

**From Task 9:** `acquire()` goes first in `app::run`, before `init_logging` (a second instance must not write the log). Replace the interim `close_requested` → `Input::Quit` in `App::logic` with the `close_to_tray` / `QuitWithWork` decision (the tray drop in `App::quit` is done). **From Task 10:** tray Quit goes straight to the controller as `Input::Quit` (`start_tray`); route it through the same decision instead (UI-local channel, the empty `MenuId::Quit` arm of `on_tray_action`). Close-to-tray only when `App.tray.is_some()`; without a tray icon a close quits (with the same decision). **From Task 11:** consume `Applied.autostart` in `save_settings` (`autostart::sync`; a failure is shown like `save_error` but does not undo the save) and sync once at startup. The quit confirmation also mentions unsaved changes when `main.draft.is_dirty()`.

**From Task 12:** the close-to-tray path calls `self.main.on_hide()` and sets `root_shown = false` itself (do not rely on the visibility poll, which needs a pass to run). Reset `root_hwnd` if the root window can ever be recreated.

**From Task 14:** a running transcription test is not work: quitting during one needs no confirmation (`Effect::Exit` already discards the test recording and cancels its upload).

**From Task 15:** the quit confirmation text is `i18n::confirm_text(lang, ConfirmAction::QuitWithWork { pending, recording })`; the General tab saves `autostart`, `start_minimized`, `close_to_tray` (read them from `main.draft.base()`). A quit while `App::relocation` is `Moving` must wait for the reply (the pipeline is moving the queue; since S-7 the controller thread keeps running and ignores the hotkey meanwhile).

**From Task 16:** the quit paths end in `App::quit`, which already drains the notifier (a `RecordingInterrupted` queued with `CompleteJob, Notify, Exit` is still shown); keep that order (notifier before the tray). A second instance exits before `panic::install` and shows no notice.

```rust
// instance.rs — §6.7
pub enum Instance { First(InstanceGuard), Second }      // named mutex "Local\ScribeHook-<user SID hash>" (per user session)
pub fn acquire() -> Instance
pub fn signal_first()                                    // Second → AllowSetForegroundWindow(ASFW_ANY), then the named auto-reset event "…-activate" → the first opens its main window; then Second exits 0
// autostart.rs — §6.6, HKCU\Software\Microsoft\Windows\CurrentVersion\Run, value "ScribeHook"
pub trait RunKey { fn get(&self) -> io::Result<Option<String>>; fn set(&self, v: &str) -> io::Result<()>; fn delete(&self) -> io::Result<()>; }
pub fn sync(enabled: bool, exe: &Path, key: &dyn RunKey) -> io::Result<()> // enabled: write `"<exe>"` if missing or different (fixes a moved exe at startup); disabled: delete if present
```
Close and quit (§6.6): ✕ on the main window → `SW_HIDE` when `close_to_tray`, otherwise quit. Quitting with a recording in progress or pending jobs asks for confirmation (in-window dialog, `ConfirmAction::QuitWithWork`). Quit path (spike): stop the recording through the controller (Task 7 rule) → pipeline `Shutdown` → unregister the hotkey → drop the `TrayIcon` → flush logs → `std::process::exit(0)`. The runtime executes effects in order: on an ending during quit they are `CompleteJob`, `Notify`, `Exit`, and `CompleteJob` (`complete_recording` + `Enqueue` sent) finishes before `Exit` triggers `Shutdown`. On the 5 s guard path there is no `CompleteJob`: the job stays `Recording` and `Worker::resume` recovers it.
- [x] **Step 1:** Tests (fake `RunKey`): `sync_writes_quoted_path_when_enabled`; `sync_fixes_moved_exe`; `sync_removes_when_disabled`; `sync_noop_when_already_correct`; `second_instance_signals_first` (`#[ignore]`-free: two `acquire` calls in one test process with a unique test name → the second sees `Second`).
- [x] **Step 2–4:** FAIL → implement → PASS.
- [x] **Step 5:** Commits: `Add single-instance guard with activation of the first instance`, `Add start-with-Windows registry sync`, `Add close-to-tray and safe quit`.

**As built:** `instance.rs`: `acquire()`/`signal_first()` wrap `acquire_named`/`signal_named` (the test uses a unique name). The activation event is created before the mutex (a second instance that sees the mutex always finds the event; auto-reset, so a signal before anyone waits is kept); the mutex name is `Local\ScribeHook-<FNV-1a of the SID text>` (FNV: stable across builds, unlike `DefaultHasher`; without a SID plain `ScribeHook`); `ERROR_ACCESS_DENIED` from `CreateMutexW` (an elevated first instance) counts as Second, any other failure runs as First; `InstanceGuard::on_activate` waits on its own event handle on the `activate` thread and the app sends `MenuId::Settings` through the tray-action channel (`start_tray` also returns its sender), like a tray double-click. `autostart.rs`: `RegistryRunKey` (`RegGetValueW`/`RegSetKeyValueW`/`RegDeleteKeyValueW`; a value of another type reads as "differs" and is replaced or removed); `app::sync_autostart` logs by kind and returns success; startup syncs only when the settings were read (`Startup.settings_read`: stand-in defaults would remove the user's entry); a failed sync on save shows `T::AutostartFailed` (unless a cleanup failure is already shown) and is retried at the next start. Close and quit: `App::on_close` (✕) hides to the tray when `close_to_tray` and a tray exist (drops an open quit question; `note_root_hidden`), else `request_quit`; tray Quit goes through `request_quit` too. `request_quit` asks (`ui/quit.rs`: `ask` + an `egui::Modal` with `widgets::confirm`) when a recording runs (any phase but `is_idle_or_saved`), `queue.pending > 0` (failed jobs are not counted: they wait for the user either way and survive a quit) or settings are unsaved (`draft.is_dirty() || unsaved_move`; `QuitWithWork` gained `unsaved`); a quit (or Yes) during a `Moving` relocation sets `quit_after_move`, shows the window and quits once the move answers. `open_main_window` sets `show_root` so an activation during the startup settle is not hidden again. Known gap: quitting with `unsaved_move` (the queue moved but the settings write failed) leaves the queue in a folder the saved settings do not name; nothing is deleted, and the question says unsaved changes are lost.

---

### Task 18: Window position persistence — ✅ done: `3ce7f45`, `3c161ea` on `feat/desktop`

**Files:** Modify `ui/widget.rs`, `ui/main_window.rs`, `ui/missing_mic.rs`, `runtime/control.rs`; Test unit tests (reuse Task 6 helpers). *As built:* only `app.rs`, `ui/draft.rs` and `win/placement.rs` changed; the planned files needed nothing.

**From Task 9:** `App::find_widget` is the restore point (`placement::restore` instead of `widget_default`, before the first show); poll `take_move_ended` from `App::logic`. **From Task 10:** the tray's Reset widget position (`on_tray_action`, `place_widget_default`) must also remove `WIN_WIDGET` from the saved settings. `window_rect` reads `rcNormalPosition`, which is in workspace coordinates for windows without `WS_EX_TOOLWINDOW` (the main window): convert before `SetWindowPos`. **From Task 11:** persist the last tab and placements with `Draft::rebase(|s| ..)` plus one `App::persist_saved(|s| ..)` that writes the saved copy (honouring `save_allowed`); `is_dirty` already ignores `main_tab` and `windows`.

**From Task 12:** `persist_saved` must keep the merged microphone entries (newly seen devices, new names) that the Microphones tab put into the draft base, so the file and `Draft::base` do not diverge; writing them is one more reason to call it.

**From Task 16:** the missing-microphone window is a `Dialog` in `App`: restore its rect in `Dialog::place` (`placement::set_rect` before `show_no_activate`, while `hwnd` is first found), poll `window_rect(hwnd)` while it is open, and save the last rect when it closes (the window is gone afterwards) and on exit while it is open. The disk-blocked window keeps its default place.

**From Task 17:** the only exit is `App::quit` (every quit ends in `Effect::Exit`): save positions there, after `control.join()` and before the tray drop and `process::exit`, from the saved copy (not the dirty draft) and only when saving is allowed (`save_refusal` is `None` since S-3). ✕ with close-to-tray hides the window (`App::on_close`): read its rect there too, before `win::hide`. The app can stay in the tray for days, so positions are saved when a move or resize ends, not only on exit.

- Widget, main window (position + size + last tab) and missing-mic window: on show → `placement::restore` (physical pixels + monitor id, §6.7), applied with `placement::set_rect` before the first show (not eframe's logical `with_position`); the value saved is `placement::current_placement`. On move/resize end (the main pump polls `widget::take_move_ended()`; for the main and missing-mic windows it compares `placement::window_rect` with the last value each tick) → `Debouncer` → write into `Settings::windows` and save (through the same save path as the settings window, so a dirty draft is never overwritten: placement saves touch only `windows` and `main_tab` of the **saved** settings, and the draft rebases).
- Also save on exit. Tray "Reset widget position" → remove `WIN_WIDGET` and move the widget to `widget_default`.
- [x] **Step 1:** Tests: `placement_save_does_not_clobber_draft` (draft has an unsaved hotkey change; a placement save keeps both); `reset_widget_removes_saved_position`.
- [x] **Step 2–4:** FAIL → implement → PASS.
- [x] **Step 5:** Commit `Remember window positions across runs`.

**As built (Task 18):**
- `win::placement`:
  - `window_rect` now reads `GetWindowRect` (screen pixels) and returns `None` while the window is minimised or maximised. This replaces the Task 10 note about converting workspace coordinates, which no longer applies. A maximised window is not remembered as maximised: it comes back at its last normal place and size (§6.7 does not ask for more).
  - `size_of(Rect)`.
  - `restore_window(h, saved, resize, fallback)`: read, restore against the monitors, `set_rect` when the place differs. With `resize`, a saved side below 120 px keeps the window's own size. Returns `false` while the rect cannot be read.
  - `Tracker`, the move/resize state:
    - `observe(key, placement, now)`: a key's first sight is not a change.
    - `mark_changed` (the tab).
    - `forget`.
    - `take(now, flush)`: after `SAVE_DELAY` of quiet, or at once with `flush`; it resets the timer.
    - `retry()`: after a failed write, try again at the next change or flush, not on a timer.
- `ui::draft::persist_saved(draft, path, edit)` writes `edit` over a clone of `draft.base`, then applies it to both copies. `Draft::rebase` stays for in-memory merges (newly seen microphones), which the next save of either kind writes.
- `App`:
  - `persist_saved` honours `save_refusal` (was `save_allowed`), logs the error kind only, and returns `false` on a failed write.
  - `place_widget` (from `find_widget` and the tray's Reset widget position, which also removes `WIN_WIDGET`) tracks the widget from where it was put. The widget is only read when a drag ends, so without this its first drag would not count as a move.
  - `place_root` restores the main window's place and size once its rect can be read. It is called from `settle_root` and `observe_windows`. If the saved place no longer fits any monitor, the window stays where eframe opened it, on the primary monitor.
  - `Dialog::place` restores only the place for the missing-microphone window (dialogs have a fixed size); the disk-blocked window passes `None`.
  - `observe_windows` runs every `logic` tick, then `save_placements(false)`. It reads:
    - the widget when `take_move_ended()` is set (the flag is taken even without a widget);
    - the main window once placed;
    - the missing-microphone window while open;
    - a change of tab.
  - `flush_placements` saves at once. It runs in `on_close` before `win::hide`, in `drop_missing_mic` (every close path, which then forgets the window so its next opening starts from what was saved), and in `quit` after `control.join()`.
- The last tab has two writers that agree: a normal Save copies it into the draft, and `finish_save` then updates `last_tab` so no placement save repeats it.
- Placement saves write the settings file on a first run before any Save, e.g. after a tab change or a move. They do this from `draft.base`, so defaults plus merged microphones.
- Tests: the plan's two tests exercise `persist_saved` directly. Five `Tracker` tests cover the first sight, the quiet period, flush, forget and retry.
- Not covered by tests, checked live: the main window's place and size came back after a restart.
- Left for the manual checks (Task 20): the widget's first drag, and mixed-DPI moves. After a move across monitors with different scaling, Windows rescales the window, and the new size is what gets saved next.

---

### Task 19: Background checks and housekeeping — ✅ done: `f408441`, `c3d7983`, `800abe6`, `fdebae2`, `54a31e5` on `feat/desktop`

**Files:** Create `runtime/disk.rs`; Modify `runtime/control.rs`, `runtime/snapshot.rs`; Test unit tests in `runtime/disk.rs`, `tests/runtime.rs`

**From Task 9:** remove `mod probe` and the `--probe` branch from `main.rs`. **From Task 10:** add `disk: DiskStatus` and `overdue_failed: usize` to `UiSnapshot` and read them in `App::sync_tray` (same lock as phase and queue) in place of `NO_DISK_CHECK_YET` / `NO_OVERDUE_FAILED_YET`. **From Task 11:** periodic validation results go to both `UiSnapshot.problems` and `MainWindow::set_problems` (when the draft is clean); `open_main_window` triggers a fresh validation. **From Task 14:** at startup (single instance, so no test runs) delete leftover `scribehook-test-*` folders in the temp directory: a quit or crash during a transcription test can leave one behind. **From Task 15:** the periodic checks read `disk.warn_bytes`, `disk.block`, `quality`, `max_recording_min` and `failed_reminder_days` from the live `controller.settings()` (saves arrive as `ControlMsg::Settings`), never from the startup settings; the low-space notice can give the archive size with `archive::total_bytes`.

**From Task 16:** periodic notices need a path to the UI: `Effect::Notify` carries `controller::Notice`, which has no `FailedOverdue`; add `controller::Notice::FailedOverdue { n }` (mapped in `From<controller::Notice>`) or a `UiEvent::Notice(notify::Notice)`. The once-a-day limit is per run unless stored. `DiskLow` from the periodic check goes through the same path (the notifier adds the archive size).

**From Task 17:** the startup sweep of leftover `scribehook-test-*` folders goes in `run` after `instance::acquire` (a second instance must not touch them) and before the stores open.

- Disk checks (§6.8a): at startup, before each recording (Task 7), every 30 s while recording (the recorder already guards every 5 s; the 30 s check updates the tray/warn state), every 5 min while the queue is not empty, for each volume that holds the work folder or the archive. The schedule is a pure `DiskSchedule::next(now, recording, queue_nonempty)` in `runtime/disk.rs`; periodic results go straight to `UiSnapshot.disk` and the tray warn state, never through `Input::FreeBytes` (the controller ignores it outside `Checking`). A `Block` while recording is only displayed: the recorder already ends the recording. `DiskLow` toasts from periodic checks are rate-limited (once per day).
- Failed reminder (§6.2): `retention::overdue_failed(jobs, now, failed_reminder_days)` → tray Warning + one notice per day.
- Remove the `--probe` code from Task 1 (`src/probe.rs` and the `--probe` branch in `main.rs`).
- [x] **Step 1:** Tests: `disk_checks_follow_schedule` (in `runtime/disk.rs`; fake clock: the effects at 0, 30 s while live; 5 min with a pending queue; none while idle with an empty queue); `failed_reminder_once_per_day`.
- [x] **Step 2–4:** FAIL → implement → PASS.
- [x] **Step 5:** Commit `Add periodic disk checks and the failed-job reminder`.

**As built (Task 19):**
- Commits: `Add periodic disk checks and the failed-job reminder`, `Delete leftover transcription-test folders at startup`, `Remove the --probe dev tool` and `Check the saved settings again every five minutes`, plus the review fixes.
- `runtime/checks.rs` (planned as `runtime/disk.rs`; it also holds the reminders):
  - `DiskSchedule { next(now, recording, queue_nonempty), checked, check_soon }`. A check runs at startup, every 30 s while a recording is being started or made, and every 5 min while `pending > 0`; otherwise none.
  - `OncePerDay::allow`.
  - `worst_status(paths, free_bytes, warn, block)`. An unreadable volume counts as Ok and is logged. Core `DiskStatus` is now ordered (`Ok < Warn < Block`, `Default` = Ok).
  - `count_overdue_failed(rows, now, days)` over `JobRow`, through the new core `retention::is_overdue_failed`. A day count below 1 (only possible in a hand-edited file) counts as 1.
- `ControlLoop`:
  - `check_disk` checks the queue root, plus the archive folder when archiving is on, against the live `controller.settings()`. It writes `UiSnapshot.disk` and logs a change.
  - A low-space notice goes out when the status is not Ok, except for a Block while recording: the recorder ends that recording itself.
  - The notice goes through `execute(Effect::Notify(Notice::DiskLow))`. The controller's own `DiskLow` before a recording is routed there too, so both share one `OncePerDay`.
  - `check_overdue` writes `UiSnapshot.overdue_failed` on every pipeline status, hourly (`OVERDUE_EVERY`) and after a settings save. It sends `Notify(controller::Notice::FailedOverdue { n })` at most once a day.
  - Both daily limits last for one run only: they are not stored, so each start can remind again.
  - A settings save or a queue move calls `check_soon`, so new thresholds or folders show without waiting for a recording.
- `App::sync_tray` reads `disk` and `overdue_failed` under the same lock as the phase and queue. The startup tray shows Ok and 0 until the first sync.
- Periodic validation (the Task 11 note):
  - `App::start_validation` validates `draft.base()` on a thread named `validate` every `VALIDATE_EVERY` (5 min), and whenever `open_main_window` runs.
  - `poll_validation` takes the result. `apply_problems` passes a changed result to `MainWindow::set_problems` when the draft is clean, and always to `ControlMsg::Problems`, which feeds the snapshot and the new `Input::Revalidated`. The hotkey's config check then uses the new result.
  - A save drops a check that is already running.
- `test_transcription::remove_leftovers(temp)` deletes `scribehook-test-*` folders, never files or links. It runs in `run()` after `instance::acquire` and before the stores open.
  - Accepted gap: the instance mutex is per session and `%TEMP%` is per user. The same user in two sessions at once (RDP) could delete the other session's running test.
- Deferred: the tray tooltip and the Status tab do not say why the icon is amber or red. The notice says it once a day. A line such as "Low disk space" or "N failed recordings waiting over X days" would fit Task 20's polish or later.
- Tests:
  - `checks`: `disk_checks_follow_schedule`, `failed_reminder_once_per_day` (OncePerDay), `count_overdue_failed_jobs_past_the_reminder_days`, `the_worst_volume_decides`, `leftover_test_folders_are_removed_and_nothing_else`.
  - `tests/runtime.rs`: `startup_disk_check_fills_the_snapshot_and_warns`, `plenty_of_space_is_ok_and_silent`, `low_space_is_reminded_once_across_both_checks`, `overdue_failed_jobs_fill_the_snapshot_and_remind_once`.
  - `tests/controller.rs`: `revalidated_problems_gate_the_hotkey`.

---

### Task 19a: Color themes and following the system mode (spec §10.1) — ✅ done: `e49c7a5`, `4096167`, `042f9dc`, `6e1711b`, `0183c00` on `feat/desktop`

**Files:** Create `crates/scribehook-app/src/theme/palettes.rs`, `win/system_theme.rs` (turn `theme.rs` into `theme/mod.rs`); Modify core `settings.rs` (+ migration test), `ui/tab_general.rs`, `app.rs`, `tray.rs`, `i18n/{mod,en,pl}.rs`; Test unit tests in `theme`, core settings tests

**From Task 11:** add `theme: bool` to `Applied`/`changes` and act on it in `save_settings` (`Theme::apply`, widget alpha).

**From Task 19:** the tray's Warning and Error icons now appear in real runs (low space, overdue failed jobs). Check both in every palette, and check that each stays distinct from Processing.

**From Task 18:** windows are placed once: the widget in `find_widget`/Reset, the main window in `place_root`. A theme change must not move or resize them. If a theme could change the widget's size, its saved rect would be stale, so keep the widget size theme-independent. The new `theme` field may already be in a settings file written by a placement save (as its default). The "missing field means default" and migration tests must hold for such a file.

**From Task 16:** the two dialogs take their colors from the global style (`disk_blocked::draw` has no `theme` argument; `missing_mic::draw` uses `theme.muted_text`); check both in every palette.

**Interfaces — Produces:**
```rust
// core settings.rs (serde, schema-compatible: a missing field means the default)
pub enum ThemeId { DefaultLight, DefaultDark, GruvboxLight, GruvboxDark, TokyoNightDay, TokyoNightNight, EverforestLight, EverforestNight, NordPolarDay, NordPolarNight }
pub enum ThemeChoice { Fixed(ThemeId), FollowSystem { light: ThemeId, dark: ThemeId } } // default: FollowSystem { light: DefaultLight, dark: DefaultDark }
pub struct Settings { …, pub theme: ThemeChoice }
// app theme/
impl Theme { pub fn of(id: ThemeId) -> Self; pub fn is_dark(&self) -> bool }   // default_dark() stays = of(DefaultDark)
pub fn resolve(choice: ThemeChoice, system_dark: bool) -> ThemeId
// win/system_theme.rs
pub fn system_prefers_dark() -> bool   // HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme == 0; missing → dark
```
- Palettes are data: each `ThemeId` maps the palette's published colors onto the tokens (background, surface, text, muted text, accent, the five status colors, border, `widget_alpha`). Take the hex values from each palette's official source when implementing and cite it in a comment. Where a palette's own colors fail the checks (e.g. two status colors too close), pick another color **from the same palette**; never invent one. `Color32::from_rgb` stays in the `theme` module only.
- `DefaultLight` is new: a light counterpart of the built-in theme, so following the system works with the defaults.
- `Theme::apply` picks egui's light or dark base visuals by `is_dark()` (it now always uses dark).
- Following the system: the app reads `system_prefers_dark()` at startup and then from `App::logic` at most once a second (the Task 10 pump keeps `logic` running), and on a change: `Theme::apply`, `win_widget::set_alpha` with the new `widget_alpha`, widget repainted; the tray follows by itself (`Tray::sync` redraws when the icon colors change). `App.theme` becomes mutable, and the widget closure (which copies `theme` when declared) picks it up on the next declaration.
- General tab: "Theme" with **Follow system** (two pickers: "Light mode" and "Dark mode", each listing every theme, light themes first; defaults the built-in pair) or **Fixed** (one picker). Theme names are proper names and are not translated; the labels are (new i18n keys).
- [x] **Step 1:** Tests: `every_theme_meets_contrast_and_status_distance` (the Task 5 checks over every `ThemeId`, incl. the selection stroke); `light_themes_are_light_and_dark_themes_dark` (`is_dark()` matches the id's name and background luminance); `resolve_follows_system_and_fixed` (table); `apply_uses_light_base_for_light_themes`; core `theme_choice_default_and_round_trip` (missing field → default, both variants serialize and load back); `theme_picker_labels_in_both_languages`.
- [x] **Step 2–4:** FAIL → implement → PASS.
- [x] **Step 5:** Manual (added to `docs/manual-checks.md` as part of Task 20): switch Windows between light and dark mode while the app runs → windows, widget and tray follow within a second; Fixed ignores the switch; the choice survives a restart.
- [x] **Step 6:** Commits: `Add theme palettes and a light default theme`, `Follow the Windows light or dark mode`, `Add the theme picker to the general tab`.

**As built:**
- `ThemeChoice::Fixed { theme }` is a struct variant (serde `tag = "mode"`: an internally tagged enum cannot hold a newtype variant of a non-struct). An unknown theme in the file (a newer version's) falls back to the default theme choice and keeps every other setting (`lenient_theme`), unlike other fields.
- Status colors are kept apart by **OKLab** distance ≥ 0.075 (`MIN_STATUS_DISTANCE`), not the Task 5 sRGB distance 60: the sRGB measure rejected pairs that are clearly distinct and passed some that are not. Contrast limits are the Task 5 ones (text and muted ≥ 4.5 on background and surface; selection ≥ 4.5; states ≥ 3 on surface).
- **Deviation from "never invent a color":** where no color of a palette passes, `palettes::readable` keeps a palette color's OKLab hue and chroma and moves only its lightness until it passes. Used for: every state of Everforest Light and Nord Polar Day (their pale grounds), Everforest Night's muted text, Nord Polar Night's recording red. Reported to the user; they may prefer the exact palette colors.
- Roles taken from elsewhere in the same palette: Everforest Night's success is the light variant's green; Nord Polar Night's busy is Frost nord9; Tokyo Night Day's surface is its background (set apart by the border), its accent blue5 and its muted text blue6.
- Display names follow the user's set: ScribeHook Light/Dark, Gruvbox Light/Dark, Tokyo Night Day/Night, Everforest Light/Night, Nord Polar Day/Polar Night. The labels are "Follow Windows" (with "In light mode"/"In dark mode") and "Always use one theme". Switching modes keeps the picks (`with_mode`): a fixed theme becomes the pick for its own mode.
- Following Windows polls `AppsUseLightTheme` at most once a second from `App::logic` (`THEME_POLL`), as above, not `WM_SETTINGCHANGE` (spec §10.1 mentions the message; the hidden app has no window of its own to receive it). egui is given an explicit theme, so it never switches by itself. A theme change takes effect on Save, like the other settings (no live preview).
- `Theme::default_dark()` was removed: `Theme::of(ThemeId::DefaultDark)`. One helper, `app::current_theme`, resolves the choice against the system mode.
- The first commit's core tests were written together with the code, so no failing run was seen for them; the picker's mode test was seen failing first.
- Commits: `e49c7a5`, `4096167`, `042f9dc`, `6e1711b` (a garbled `§`), `0183c00` (review fixes: names, Tokyo Night Day accent, a tray test that the processing, warning and error dots differ in every theme, cleanups).

---

### Task 20: README and app manual checks — 🔄 in progress on `feat/desktop`

**Files:** Modify `README.md`, `docs/manual-checks.md` (new section "Desktop app")

**From Task 16:** the README's removal section names what stays after deleting the folder: the toast registration `HKCU\Software\Classes\AppUserModelId\ScribeHook` (`reg delete` it), besides `%LOCALAPPDATA%\ScribeHook` and the Credential Manager entries. Manual checks: the missing-microphone and disk-blocked windows open from the tray (main window hidden) without taking focus, in the UI language; a toast for a delivery (with the option on), a failure, a low-space warning with "Open archive"; a forced panic (debug build) logs location only and shows one notice.

**From Task 17:** the README's removal section also gives `reg delete HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v ScribeHook` (for a folder deleted before the option was turned off). Manual checks: ✕ hides to the tray (recording and widget keep working; a tray double-click or a second start brings the window back); with the option off ✕ quits; the quit question appears with a recording, with waiting recordings and with unsaved changes, and not otherwise; `reg query` shows the quoted exe path while start-with-Windows is on, and none when off; a second start while the window is hidden or while recording opens the first one's window and writes no second log; start minimized with a settings problem still opens the window.

**From Task 19:** manual checks:
- **Low space:** set the warning threshold above the free space and Save. Within seconds the icon turns amber and one notice with "Open archive" appears. Set the block above the free space: the icon turns red and the hotkey shows the refusal window. A second notice comes only after a day or a restart.
- **Overdue failed:** make a job fail, then set the reminder days to 1 and wait a day (or edit `first_failure_at` in its `job.json` while the app is closed). After a start you should see an amber icon and one notice.
- **Revalidation:** delete the API key in Credential Manager. Within 5 minutes, or when the main window opens, the banner shows it is missing and the hotkey opens the Status tab. Restore the key and the banner clears.
- **Startup cleanup:** a `scribehook-test-*` folder left in `%TEMP%` is gone after a start, and the log says "leftover test recordings deleted".

**From Task 19a:** README "Themes": the ten themes by their names (not translated), the default (follow Windows: ScribeHook Light / ScribeHook Dark), and the General tab choice ("Follow Windows" with a pick for each mode, or "Always use one theme"). Manual check **D16**:
- switch Windows between light and dark mode while the app runs, with the main window hidden too: windows, widget and tray follow within about a second; "Always use one theme" ignores the switch; the choice survives a restart;
- in each theme family (Gruvbox, Tokyo Night, Everforest, Nord, light and dark): the two dialogs, the widget text and the tray's blue, amber and red dots are readable and distinct; a light fixed theme on a dark taskbar still shows a visible tray icon;
- a theme change does not move or resize the widget or the windows.

**From Task 18:** the settings file can appear on a first run before any Save (a tab change or a window move writes it). First-run checks must not assume it is absent. Manual checks:
- the widget, the main window (place, size, last tab) and the missing-microphone window come back after a restart;
- the widget's **first** drag of a run is remembered;
- a window left on a second monitor that is then unplugged comes back on the primary monitor (D6);
- a window dragged between monitors at 100 % and 150 % keeps a sensible size;
- a window maximised at quit comes back at its normal size;
- Reset widget position moves it to the corner, and it stays there after a restart;
- a read-only or unreadable settings file means no position is written (the log says so for a failed write).

A move within half a second of a killed process is lost by design (the save waits for the move to end).

- README: install (unzip → run), first run, the SmartScreen warning for an unsigned exe (§8a), the hotkey, the tray, where data lives, how to verify the HMAC signature in n8n (§6.4), uninstall (turn off autostart, delete `%LOCALAPPDATA%\ScribeHook` and the Credential Manager entries `ScribeHook:*`).
- Manual checks, desktop app (each with the expected result):
  - **D1** Hotkey while typing in Notepad → widget, no lost keys. **D2** Click Stop & send / Discard while typing → Notepad keeps focus. **D3** Drag the widget while typing → it moves, Notepad keeps focus. **D4** Widget not in the taskbar or Alt+Tab.
  - **D5** Privacy indicator: the microphone icon (including the tray overflow) is lit only during `● REC` and while the Microphones tab is open, off otherwise (spike check 7).
  - **D6** 125 % / 150 % scaling and a second monitor: sizes, positions and restore after unplugging the monitor (spike check 8).
  - **D7** No preferred mic → the window lists devices; hotkey again → same window in front; "Microphone settings" opens the Microphones tab.
  - **D8** Low disk (set the warning/block thresholds above the current free space) → warning notice / refusal window; during recording → auto-stop and queue.
  - **D9** Language switch PL ↔ EN ↔ System, without restart: tray, widget, windows, notifications.
  - **D10** Start with Windows → sign out/in → app in the tray only; move the exe → start it once → the Run entry is fixed.
  - **D11** Second launch → the first instance's window comes up, no second tray icon.
  - **D12** Quit during recording → after restart the note is delivered.
  - **D13** Test ElevenLabs → text shown; no job, no archive entry, no webhook call, no file left in `%TEMP%`.
  - **D14** Test webhook per destination kind; switch destination with a job queued → it goes to the old one.
  - **D15** Computer restart with a job in the queue (no network before) → delivered after start and network.
  - **D16** Themes and following Windows (see From Task 19a).
- [ ] **Step 1:** Write both. **Step 2:** The user runs D1–D16. Record the results in the checklist (✅/❌ + notes); fix the failures in follow-up commits before Task 21's release step.
- [x] **Step 3:** Commit `Document the desktop app and its manual checks`.

**As built (Task 20):** the review against the code found that the tray shows failed notes as red (`tray_state`: `failed > 0` ranks above the overdue warning), so overdue failed notes never turn the icon amber; amber means low disk space only. The docs say so; the overdue reminder is the notice. The `tray_state` test case with `overdue` and no failed notes cannot happen in practice. D7 splits a set-but-unplugged preferred microphone (missing-microphone window) from none set (Status tab); D7 and D15 gained mic-unplug and network-back checks (spec §7). Step 1 written: `1d18ef3`, review fixes in the next commit; Step 2 (the user's D1–D16 run) is open.

**From the code analysis (2026-12-19, S-1 to S-8):**
- **Give-up:** the 24 h give-up runs per stage from its own first failure (`Job::stage_failed_at`), and a stage gives up only after `GIVE_UP_LATE_FAILURES` (3) failures past it; `first_failure_at` drives only the Failed reminder.
- **Attempts:** the worker runs a stage as an `Attempt` (`Worker::next_attempt`, `Attempt::run`, `Worker::finish_attempt`), so the pipeline host applies commands while an upload or a delivery runs.
- **Dead connections:** every HTTP client turns on TCP keepalive.
- **Settings:** `settings::read` lays the file over the defaults value by value (`Loaded::skipped`), copies such a file aside, and reports a newer `schema_version` (`Loaded::newer`). The app then refuses to save (`App::save_refusal`, `T::SettingsNewer`) and shows `Notice::SettingsPartlyRead` or `Notice::SettingsNewer`.
- **Delivery:** a settings read error during a delivery is retryable.
- **WAV:** the WAV writer calls `sync_data` every 5 checkpoints and `sync_all` at the end.
- **Pump:** the main pump ticks once a second.
- **Queue move:** the controller does not block during a queue move (`ControlLoop::moving`; `Input::MoveStarted` and `MoveEnded` make the controller ignore the hotkey; the completion and removal retries pause).
- **Removal retry:** a discarded job's removal backs off and is left to the next start after 30 tries.

**From the manual checks:** eframe shows the root window after its first painted frame, even when built invisible, so a start in the tray flashed the settings window. `settle_root` cloaks the root (`win::cloak`, DWM) until it decides: shown → uncloak, then bring it to the front; hidden → hide, then uncloak. A start in the tray shows `Notice::Started { hotkey }` ("ScribeHook is running"), chosen by `notify::start_notice(window_shown, &settings)`; the General tab's **Notify when started in the tray** (`Settings::notify_on_start`, default on) turns it off. A recorder thread that dies ends a running transcription test and answers every Prepare in flight (`AudioError::RecorderGone`).

---

### Task 21: CI, release workflow, CHANGELOG, version 1.0.0 (spec §8a)

**Files:** Create `.github/workflows/ci.yml`, `.github/workflows/release.yml`, `CHANGELOG.md`, `LICENSE` (license is the user's choice: **ask before this task**), `.cargo/config.toml` (`[target.x86_64-pc-windows-msvc] rustflags = ["-C", "target-feature=+crt-static"]`); Modify root `Cargo.toml` (version)

**From Task 16:** if a package or installer is ever added, it removes `HKCU\Software\Classes\AppUserModelId\ScribeHook` on uninstall and can ship an icon for its `IconUri`.

- `ci.yml` (push + pull_request, `windows-latest`): toolchain from `rust-toolchain.toml`; `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo test --workspace` (hardware/Credential-Manager tests stay `#[ignore]`d); the "colors only in the theme module" grep check from Task 5 (`Color32::(from_|[A-Z]{3,})` outside `crates/scribehook-app/src/theme/`, `TRANSPARENT` allowed); then a `--release` build that fails if `scribehook.exe` still imports `VCRUNTIME`/`api-ms-win-crt-*`, uploaded with the README as the run artifact `ScribeHook-<commit>-windows-x64`. Cache `~/.cargo` and `target` (`Swatinem/rust-cache`), and pin actions by version.
- `release.yml` (tag `v*`): fail unless the tag equals `v` + the workspace version (read with `cargo metadata`); `cargo build --release -p scribehook-app --target x86_64-pc-windows-msvc`; package `ScribeHook-X.Y.Z-windows-x64.zip` (`scribehook.exe`, `README.md`, `LICENSE`, the CHANGELOG section of that version) + `.sha256`; create the GitHub Release with the CHANGELOG section as notes (`gh release create`). No secrets or personal settings in the package (§8a).
- `CHANGELOG.md` (Keep a Changelog): `## [1.0.0]` summarising Plans 1–2.
- [ ] **Step 1:** Add the workflows and `.cargo/config.toml`; push the branch; CI green.
- [ ] **Step 2:** Check the static CRT: CI fails if `scribehook.exe` imports `VCRUNTIME*.dll` (a byte scan of the release exe); `dumpbin /dependents` confirms it by hand.
- [ ] **Step 3:** **Only after the user's D1–D16 pass:** bump `[workspace.package] version` to `1.0.0`, fill CHANGELOG, merge to `main`, and tag `v1.0.0` — tagging and publishing the release are outward-facing: **ask the user first**.
- [ ] **Step 4:** Commits: `Add CI workflow`, `Add release workflow with version check and checksums`, `Add CHANGELOG`, `Release 1.0.0`.

---

## Out of scope (later plans)

Downloadable or imported themes (§10.1: untrusted data, validated), profiles with several hotkeys, more transcription providers, post-transcription actions, MSI, auto-update, code signing (§2 non-goals).
