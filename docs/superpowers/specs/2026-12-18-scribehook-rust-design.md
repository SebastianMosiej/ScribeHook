# ScribeHook (Rust) – Design

Date: 2026-12-18 · Status: accepted (2026-12-18)

## 1. Goal and rationale

A voice note with a single keyboard shortcut: **fast start → recording → stop → transcription (ElevenLabs Scribe) → send the text only to a webhook (Make / n8n)**. This baseline behavior is inviolable.

The AutoHotkey prototype (`ScribeHook.ahk`) confirmed the flow but exposed weaknesses: three processes glued together with temporary files (AHK + ffmpeg + curl), ~1.5 s of microphone start latency due to dshow, the microphone identified by a fragile name, the API key in plain text and on the command line, no queue/retry, files in `%TEMP%` (cleaned by the system), configuration in code.

The user chose: **a single native Windows application in Rust** (instead of hardening the AHK script or moving the logic to n8n). Priorities: **stability, security, flexibility**. Settings are done mostly once, at the start; after that it is just use. Features will be added iteratively.

## 2. Goals, non-goals, anti-goals

**Goals**
- Recording start that feels instantaneous (target: < 300 ms from the shortcut to actually capturing samples).
- No recording is lost: it survives no network, an API error, an application restart and a computer restart.
- Secrets (API key, webhook URL, HMAC secret) never in plain text on disk, in logs or on the command line.
- Configuration through a settings window, without editing files; all missing items shown at once (a requirement from the prototype).
- Architecture ready for further features (other transcription providers, other targets, profiles).
- Versioned releases of ready-to-use Windows binaries built by a GitHub Actions workflow, starting at **1.0.0** (user requirement 2026-12-18, §8a).

**Non-goals (for now)**
- Systems other than Windows 10/11 x64.
- Local transcription (Whisper) – a place is reserved in the architecture, no implementation.
- MSI installer, auto-update, code signing.
- Editing the transcription before sending.

**Anti-goals (failure, even if it "works")**
- A lost recording.
- A widget stealing focus from the application the user is typing in.
- A secret or note content in a log.
- Modal error windows interrupting work.

## 3. Constraints

- Rust stable (installed: cargo 1.91). Windows x64. A single `.exe` file, no runtimes or external programs.
- Reference microphone: any USB microphone; it must work with any input device.
- API: `POST https://api.elevenlabs.io/v1/speech-to-text` (another https address, e.g. EU data residency or a proxy, can be set under Transcription → Advanced), header `xi-api-key`, multipart (`model_id`, `file`, `file_format` = `pcm_s16le_16` | `other`, optionally `language_code`, `tag_audio_events`, `timestamps_granularity`).
- Webhook: HTTP POST JSON UTF-8; success = 2xx. Each destination waits `timeout_secs` for the answer (30 s by default, 5–600 s, "Wait for an answer"). A delivery that was sent but got no answer in time may have run, so it is retried only after 10 min and the Status tab says it may have arrived. A `Retry-After` from either service is honoured (at least that wait, at most 1 h). A redirect is a settings problem unless the destination turns on "Follow redirects" (for a Google Apps Script web app, which redirects after running the note): then up to 5 are followed, never from https to http, a 307/308 (which would post the note again) and a token header never to another host. A note that failed on a redirect is not requeued by a settings save or a start (the webhook may have run it); a manual Retry sends it again.
- The default shortcut must not collide with shortcuts that other common tools (e.g. AutoHotkey scripts) tend to register; `Ctrl+Alt+R` was free in the spike, and the shortcut is configurable. Windows treats Ctrl+Alt as AltGr, so a Ctrl+Alt shortcut that types a character with the current keyboard layout (Polish Ctrl+Alt+S is "ś") would take that character from every program: the General tab warns about it.

## 4. Approaches considered (user decision)

| Approach | Pros | Cons |
|---|---|---|
| A. Hardened AHK | fastest | still ffmpeg/curl, Ctrl+C hack, poor testability |
| **B. Native application (chosen)** | stability, WASAPI, secure secrets, queue, tests | the most work up front |
| C. Thin client + logic in n8n | key off the laptop, features in n8n | audio through an extra server, file limits in Make, a queue is still needed |

Language for B: C# vs Rust – **Rust chosen** (small standalone exe, low resource use, strict compiler; cost: harder GUI).

## 5. Architecture

A single process, three logical threads:

```
 ┌──────────── UI thread (event loop) ───────────┐
 │ global shortcut · tray icon · widget ·        │
 │ settings window · notifications               │
 └──────────▲───────────────────┬────────────────┘
            │ events (channel)   │ commands (channel)
 ┌──────────┴─────────┐  ┌──────▼─────────────────────────┐
 │ Recorder (thread)  │  │ Pipeline worker (thread/tokio) │
 │ WASAPI → WAV to    │  │ on-disk job queue:             │
 │ disk as it goes    │  │ Transcriber → Sink             │
 └────────────────────┘  │ retries with backoff           │
                         └────────────────────────────────┘
```

Modules (a binary crate with internal modules; splitting into a workspace is the implementer's call):
- `config` – settings (JSON) + validation returning a **list of all** problems.
- `secrets` – secrets in Windows Credential Manager (DPAPI underneath).
- `audio` – device enumeration, recording, resampling, WAV writing.
- `pipeline` – job queue, state machine, retries.
- `transcribe` – `Transcriber` trait + `ElevenLabs` implementation.
- `sink` – `Sink` trait, the HTTP destination adapter and the `build_sink` factory; `destination` – destination profiles and the preset table (§6.4a).
- `ui` – tray, widget, settings, shortcut, notifications.
- `logging` – file logs with rotation.

The `Transcriber` and `Sink` traits are extension points for future features (local Whisper, multiple webhooks, profiles with different shortcuts/targets).

## 6. Details

### 6.1 Recording
- WASAPI shared-mode capture via the `wasapi` crate (direct access to the **stable device ID**).
- **Microphone selection – three groups (user requirement):**
  - **Preferred** – an ordered list; the first connected one from the list is used. Devices are matched by endpoint id only. Windows gives a USB headset without a serial number a new id in another port or dock, so when no preferred id is connected and exactly one connected device the user has not grouped (Neutral) carries a missing preferred entry's name, the missing-microphone window offers it ("make it preferred"); it is never used or made Preferred unasked, as many different devices share a generic name. Accepting it marks it Preferred in the Microphones tab, unsaved until Save.
  - **Blocked** – never used, not even as a fallback.
  - **Neutral** – all the rest, including new/unknown devices.
  - Devices are remembered by ID (with the last known name, so that disconnected ones are visible in the settings list).
  - At recording start the widget briefly shows the name of the microphone in use (e.g. "REC · USB Mic").
  - **No preferred microphone connected → recording does NOT start (user decision).** A small window appears: "None of the preferred microphones is connected" + a list of currently connected ones (with their group: neutral/blocked) and the buttons **"Microphone settings"** (opens the main window directly on the microphones section, where the groups can be changed, including unblocking a device) and **"Close"**. Neutral microphones are never used automatically – only after being added to preferred. Pressing the shortcut again while the window is open does not open a second one, it brings the existing one forward.
  - Settings: a list of all known microphones with a live level, ↑/↓ buttons (order of preferred) and a group selector.
- **The audio client is opened at application start and on device change, but the stream is started only by the shortcut** (target < 300 ms). The microphone is not active between recordings (the Windows privacy indicator does not stay lit). If the spike measurement shows that `Start()` alone is slow, the decision goes back to the user (see §9).
- A start that gives no audio for 3 s re-opens the device once; 3 s more without audio ends it as "microphone not responding" (no empty file is kept). The wait is long because a Bluetooth headset switches to its hands-free profile when capture starts, which often takes 1–3 s, and a re-open mid-switch restarts it.
- **Recording quality – selectable in settings (user requirement):**

  | Quality | File on disk | Upload to ElevenLabs | Size |
  |---|---|---|---|
  | **16 kHz (default, recommended)** | WAV 16-bit mono | raw PCM, `file_format=pcm_s16le_16` (the format recommended by ElevenLabs, lower latency) | ≈ 1.9 MB/min |
  | 24 kHz | WAV 16-bit mono | the whole WAV file, `file_format=other` | ≈ 2.9 MB/min |
  | 48 kHz | WAV 16-bit mono | the whole WAV file, `file_format=other` | ≈ 5.8 MB/min |

  Rationale for the default: the band up to 8 kHz contains the information needed for speech recognition; ElevenLabs lists 16 kHz/16-bit/mono as the only native batch format and the "best balance" in the realtime API. Higher qualities make sense mainly for listening back/archiving. Settings show a short description of these trade-offs next to the selector.
  - A quality change applies to subsequent recordings; `job.json` stores the sample rate and upload method of each job, so the queue works independently of the current setting.
- **Resampling from the device's native rate (e.g. 48 kHz) must use `rubato` with an anti-aliasing filter** (sinc / FFT resampler). Naive decimation is not allowed – aliasing degrades transcription. When the quality equals the device rate, resampling is skipped. Downmix to mono: channel average.
- **16-bit WAV written incrementally to disk during recording** (`hound`) – an application crash does not lose the recording; the WAV stays playable.
- **No FLAC encoding** (user decision): fewer components and error paths. At 16 kHz only the samples from the WAV file's `data` chunk are sent (offset read from the header, not hard-coded as 44 B).
- Recording length limit: configurable (default 30 min, 1–240 min; every numeric setting's range lives in one table in the core, `limits`, which builds the fields and checks a hand-edited file), after which it automatically stops and sends.
- Microphone disconnected mid-recording: stop, keep what was recorded, the job goes to the queue, notification.

### 6.2 Queue and retries (the heart of stability)
- Directory `%LOCALAPPDATA%\ScribeHook\jobs\<id>\` per recording: `audio.wav`, `job.json` (state, attempts, last error, transcription).
- `id` = UUID v7 (time-sortable).
- States: `Recording → Recorded → Transcribed → Delivered` (+ `Failed` after retries are exhausted, + `Discarded`). `job.json` is written atomically (write to a temporary file + rename). A `job.json` from a newer build is read as far as understood: an unknown state as `Failed` (the user can retry or delete it), an unknown failure class or error left out. A job folder whose `job.json` still cannot be read stays on disk untouched and is counted on the Status tab.
- **The transcription is stored in the job** – retrying the webhook does not call ElevenLabs again (cost).
- Retried: network errors, timeouts, HTTP 408/429/5xx. Backoff: 10 s, 30 s, 2 min, 10 min, 30 min, then every 1 h; max 24 h per stage by default (settable in General, 1–168 h; transcription, delivery) counted from that stage's first failure, then `Failed` after 3 more failed attempts (a PC that slept through the 24 h gets its retries when it wakes). 4xx (other than 408/429) → `Failed` immediately (bad key/URL – retrying will not help).
- After application start: resume all unfinished jobs; `Recording` with no recording in progress → `Recorded` (whatever was saved).
- Jobs are processed in order (FIFO), one at a time.
- Success → move to the archive (if enabled, §6.8a) or delete the job directory. `Discarded` → deleted immediately. Full deletion rules: §6.2a.
- **`Failed` is never deleted automatically** (anti-goal: a lost recording) – only manually via "Delete" from the menu. When `Failed` jobs are older than N days (default 7), the tray icon and a notification remind about it.
- Every `Failed` has a cause: `Config` (401/403/404, missing key/URL), `Content` (empty transcription, 4xx concerning the file), `Exhausted` (retries used up). **Saving changed settings (key, URL, model) automatically resumes `Failed/Config` jobs**: those that failed at transcription when a transcription setting or the key changed, those that failed at delivery when their destination (its entry, URL or secret) changed; a save that changed neither (a theme, the shortcut) resumes nothing, so a revoked key never re-uploads the whole queue. An app start resumes each `Failed/Config` job once (the settings may have been fixed while the app was closed), not again at later starts. These automatic resumes keep the job's first failure time, so the reminder about long-failed notes still fires; a manual Retry starts it over. The others – manually via "Retry" (one by one or all). Without an API key, the transcription fails as `Config` without uploading the audio. The HTTP code → error class table lives in one place.

### 6.2a Deletion rules (collected in one place)

Principle: **only what reached its target, what the user discarded themselves, or what fell out of the archive according to their limits disappears automatically.**

| Situation | What | When |
|---|---|---|
| Delivered (2xx) | job directory | immediately; with the archive enabled – moved to the archive instead of deleted |
| "Discard" | the recording | immediately, nothing is sent |
| `Failed` | nothing automatically | manually only; reminder after 7 days |
| Crash / restart during recording | nothing | the saved fragment goes to the queue |
| Out of disk space (block) | nothing | the application never frees space at the expense of the queue |
| **Test recordings** (e.g. "Test ElevenLabs" in settings) | the recording and the response | **immediately after the test**; they never go to the queue, the archive or the webhook |
| Archive | oldest entries | by the limit of days OR number of entries (§6.8a) |
| Logs | log files | after 14 days |

- **Manual "Delete"** (tray menu / status tab): confirmation for every single `Failed` note; additionally **"Delete all failed (N)"** with the count in the confirmation. The same for archive entries ("Delete", "Clear archive (N)").
- **Deletion method:** plain deletion bypassing the Recycle Bin. No secure overwriting (it gives no guarantee on SSDs); protecting content on disk = future file encryption (out of scope).
- All rules live in one module (`retention`) – a single policy table, not scattered `if`s.

### 6.3 Transcription (ElevenLabs)
- `reqwest` (rustls), multipart; `model_id` (default `scribe_v1`), `language_code` (empty = autodetect), `tag_audio_events=false`, `timestamps_granularity=none`. In `settings.json` these sit in a provider-neutral `transcription` block (`provider` = `elevenlabs`, `model`, `language`, `base_url`, `tag_audio_events`; schema v2, a v1 file is migrated on load); jobs record only the WAV sample rate, and each adapter picks its upload format. Another service is a `TranscriptionProvider` variant, an arm in `transcribe::build_transcriber` and its API key (`SecretKey::ApiKey(provider)`).
- Timeouts: connection 15 s, total depends on the recording length (min. 120 s).
- Empty transcription → job `Failed` with the message "empty transcription" (audio kept).

### 6.4 Webhook
Payload (backward compatible with the prototype – the first four fields unchanged):
```json
{
  "text": "…",
  "timestamp": "2026-12-18 10:00:00",
  "duration_sec": 12,
  "source": "windows-scribehook",
  "id": "0193…-uuid-v7",
  "schema_version": 1,
  "recorded_at": "2026-12-18T10:00:00+01:00",
  "language": "pol",
  "app_version": "0.1.0"
}
```
- Headers: `Content-Type: application/json; charset=utf-8`, `Idempotency-Key: <id>`.
- **Optional HMAC signature** (when a secret is set): `X-ScribeHook-Timestamp: <unix>`, `X-ScribeHook-Signature: sha256=<hex(HMAC_SHA256(secret, timestamp + "." + body))>`. Verification instructions for n8n in the README.
- `source` is configurable.
- No Make/n8n scenario receives data from the prototype yet (confirmed by the user) – changing `source` and the new fields/headers requires no migration on the receiver's side.

### 6.4a Destinations (Make, Zapier, n8n, … – modular, user requirement 2026-12-18)
The user wants to try other automation platforms later (Zapier, Make, n8n, others) and switch between them easily. **One destination is active at a time**; switching is a settings change (user decision 2026-12-18 – no fan-out to several destinations at once for now).

- **A destination is data, not code:** `Destination { id, kind, name, payload_format, auth, timeout_secs, follow_redirects }` in `settings.json`; its URL and auth secret live in Credential Manager under per-destination accounts (`destination:<id>:url`, `destination:<id>:secret`). `settings.active_destination` names the one in use.
- **`DestinationKind`** (`Generic`, `Make`, `Zapier`, `N8n`, `Discord`, `Slack`, `Teams`; later e.g. Pipedream, IFTTT) maps to a **preset** in ONE table: default payload format, default auth mode, expected URL hosts (e.g. Make `*.make.com`, Zapier `hooks.zapier.com`) used only for a settings warning. Adding a platform = one enum variant + one preset row (+ a payload encoder or auth mode only if the platform needs a new one). Pipeline, queue and UI flow do not change.
- **`PayloadFormat`** – how a `Payload` becomes the request body; one encoder per format in one `match`. v1 ships `ScribeHookV1` (the flat JSON of §6.4, which Make, Zapier and n8n all accept as-is). Chat webhooks have their own: `DiscordV1` (`content`, mentions off), `SlackV1` (`text`, with `&`, `<`, `>` escaped) and `TeamsCardV1` (the text in an Adaptive Card, for a Teams workflow "When a Teams webhook request is received"). They carry the text only. A note too long for one chat message (Discord 2000 UTF-16 units, Slack 4000 characters after escaping, Teams 20,000 bytes of text as JSON) is never cut: it is sent as several messages in order, each starting with "(k/n) " and split at a space where possible. The job counts the parts the webhook accepted, and of how many (`delivered_parts` in `job.json`), so a retry sends only the rest; a different count of parts (the format changed) and a requeue of a Failed job (the URL may have changed) send the note again from its first part; each part has its own `Idempotency-Key` (`<id>-<k>`).
- **`AuthMode`** – `None`, `Hmac` (the §6.4 signature headers), `HeaderToken { header }` (e.g. n8n Header Auth, Make's `x-make-apikey`). One `match` builds the headers.
- **One HTTP adapter** serves all kinds (they are all "POST JSON, 2xx = success"); a platform that needs different behaviour gets its own `Sink` implementation chosen in the single factory `build_sink(destination)`.
- **Jobs remember their destination:** the job stores `destination_id` at creation, so switching the active destination never re-routes notes already in the queue. A job whose destination was deleted fails as `Config` (and is resumed automatically like any other `Config` failure once a destination with its id exists again and changes, or at the next start).
- **Not chosen:** dynamically loaded plugins (DLLs/scripts). Rust has no stable plugin ABI, and loading third-party code into an app that holds API keys is a security risk; the platforms differ in data (URL, body shape, auth header), which the preset table covers.

### 6.5 Secrets and privacy
- ElevenLabs key and each destination's URL and auth secret (§6.4a) in **Windows Credential Manager** (the `keyring` crate), never in `settings.json`.
- Logs: never secrets, never transcription content; the webhook URL is masked (host only).
- Audio and transcriptions only in `%LOCALAPPDATA%\ScribeHook` (per-user ACL); after delivery they are deleted or moved to the archive with a limit (§6.2a, §6.8a). The archive means deliberately keeping note content on disk. Encrypting audio files on disk – out of scope (an option for later).
- HTTPS enforced for ElevenLabs; for the webhook, a warning in settings on `http://`.

### 6.6 Settings and first run
- `%LOCALAPPDATA%\ScribeHook\settings.json` (non-secret): shortcut, microphone groups (ID + last name), language, model, source, limits, retention, window and startup flags, window positions and sizes (widget, main window, missing-microphone window), settings `schema_version` (migrations). A value this version does not understand keeps its default (a list item, such as a destination of an unknown kind, is left out) and the file is copied aside before a save can drop it; a file whose `schema_version` is newer is used as far as understood and never saved over; a file that is not JSON is moved aside and defaults are used.
- First run or invalid configuration → the settings window opens with a **list of all problems at once** (user requirement).
- Settings window: microphone list in three groups (§6.1) + **live level indicator**, secret fields (masked), shortcut (a "press the combination" field – or text, the implementer's call), language, "Test ElevenLabs" (a short test recording → shows the transcription), "Test webhook" (sends a payload with `"test": true`), window and startup flags (below).
- Settings take effect without restarting the application.
- **Window and startup flags (user requirement, each enabled separately in settings):**
  - **Start with Windows** – an entry in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (no administrator rights); when the flag is enabled the application stores the current exe path and corrects it at startup if the file was moved.
  - **Start minimized** – after launch no window is shown, the application goes straight to the tray (shortcut active). Exception: missing/invalid configuration always opens the window with the list of problems.
  - **Closing the window = minimize to tray** – the ✕ button hides the window and the application keeps running; exit only from the tray menu "Quit". When the flag is off, ✕ quits the application (with confirmation if recording is in progress or the queue is not empty).
  - Defaults on first run: start with Windows – off (the user enables it deliberately), start minimized – on, close = minimize – on.
- Main window = the settings window with a status tab (queue, recent errors); opened from the tray or by double-clicking the icon.

### 6.7 Widget and tray
- Widget: small, borderless, always on top, semi-transparent dark, bottom-right corner of the work area by default, **never takes focus**.
  - "Starting…" (yellow) → `● REC 00:00` (red, from the moment of actual capture) → after stop: "Saved – processing" → disappears after ~1.5 s.
  - Buttons: **"Stop & send"** (= the shortcut), **"Discard"** (stop, delete, no sending).
- **Change from the prototype (designer's call):** after stop the widget does not block for the duration of transcription/sending – work proceeds in the background through the queue, and the shortcut immediately lets you record the next note. Processing status: tray icon (normal / processing / error) + a Windows notification on success (optional) and on error. Failure notices of one kind (a failure class, or the archive) that come within ~3 s are shown as one, with the number of notes, so a shared cause does not flood the Action Center.
- **Window positions remembered between runs (user requirement):** the widget, the main window (position + size + last tab) and the missing-microphone window. Saved to `settings.json` after a drag/resize ends (with a ~500 ms delay, not on every pixel) and on exit. On restore: if the saved position does not fit on any current monitor (disconnected monitor, resolution/DPI change), the window returns to the default position on the primary monitor; positions are stored in physical pixels together with a monitor identifier. Tray menu option "Reset widget position".
- Tray menu: Record/Stop · Queue (N pending, M errors) → Retry all / Open folder · Settings · Open log · Quit.
- Single instance (named mutex); a second instance opens the first one's settings or simply exits.

### 6.8 Logs
- `tracing` + `tracing-appender`, daily rotation, 14 days, `%LOCALAPPDATA%\ScribeHook\logs`.
- Panic hook: write to the log + notification; jobs on disk survive.

### 6.8a Storage and free disk space (user requirement)

**Locations**
- **Working folder** (the queue: recording in progress, pending jobs and `Failed`) – by default `%LOCALAPPDATA%\ScribeHook\jobs`, changeable in settings. One process uses it at a time: it holds a hidden `.scribehook.lock` open, unshared. A folder another process uses (another Windows account, the dev tool) is refused when chosen, and at the start the default one is used instead, with a notice.
- **Archive (user requirement)** – after successful delivery the job goes to the archive instead of being deleted.
  - Entry = directory `<archive folder>\YYYY-MM\<YYYY-MM-DD_HH-mm-ss>_<id>\` containing `audio.wav`, `transcript.txt` (UTF-8) and `meta.json` (the sent payload + delivery date + quality).
  - Default: **enabled**, folder `%LOCALAPPDATA%\ScribeHook\archive`, changeable (the same validation rules as the working folder, except the network-drive ban – for the archive only a warning).
  - **Limit: X days OR X entries – deletion fires on whichever is met first (user decision).** An entry is deleted when it is older than X days **or** when there are more than X entries (then the oldest beyond the limit). Default 30 days / 500 entries (designer's call). Either limit can be disabled (0 = no limit); with both disabled, a warning in settings about unbounded growth.
  - Cleanup: at startup, after each entry is added, and once a day.
  - Moving to the archive on the same volume = rename; on a different one = copy + verification + deleting the job. An archiving error does not undo delivery: the job stays in the working folder as `Delivered` + a warning (once), retried quietly after 1 min, then with a doubling wait up to every 10 min, at once after a settings save, and at the next start.
  - On a low-space warning the notification gives the archive size and offers "Open archive" – with no automatic cleanup.
- Folder validation on selection: writable; **network drive rejected for the working folder** (also when reached through a `subst` drive, a junction or a link: the nearest existing folder is resolved to its final path, off the UI thread, since that can wait for the share); warning for cloud-synced folders: in a Windows cloud-files sync root (OneDrive, iCloud, Dropbox, Box and others register one), under `%OneDrive%`, or in a folder named after a sync client (Dropbox, Google Drive / My Drive, iCloud Drive, Nextcloud, pCloud Drive, OneDrive / OneDrive - …; not "Box", which names too many other folders). A path on a share is never resolved for the cloud check. An archive on a share is allowed (a warning), so nothing waits for it where a stall would hurt: the check at the app's start takes it as writable (the full check runs on its own thread right after), delivered notes are archived and the archive cleaned only after the queue has been resumed, and the free-space check of the tray and the recording leaves it out.
- Changing the working folder: the queue is moved only when idle; same volume → rename, different → copy + verification (size/checksums) + deleting the source.

**Space requirements:** mono 16-bit WAV ≈ 1.9 / 2.9 / 5.8 MB/min (16 / 24 / 48 kHz); no intermediate files (no FLAC). Worst case at the 30 min limit: ≈ 58 / 86 / 173 MB per job.

**Two free-space thresholds (user decision):**
- **Warning** – a fixed value, default **2 GB**: yellow tray icon + notification; recording remains possible.
- **Block** – a mode selectable in settings:
  - **Fixed value** – default **500 MB** (the user's value; the default mode),
  - **Computed from the recording limit** – 2 × the worst case of a single job at the **current quality** (MB/min of the quality × limit in min × 2; at 30 min: ≈ 115 / 173 / 346 MB for 16 / 24 / 48 kHz), never below 200 MB (designer's call – a safety minimum for the system).
  - Below the block: a new recording does not start (a window with the information and an "Open working folder" button); a recording in progress is stopped automatically, saved and goes to the queue + notification.
- Validation: the warning threshold must be greater than the (computed) block – otherwise an error in the combined list of settings problems. Settings show the computed block value live.
- Checks: at startup, before each recording, every 30 s during recording, every 5 min while the queue is not empty; for each volume holding a working folder/archive (an archive on a share is left out: an offline one would stall the checks).

### 6.8b UI language (user requirement)
- All application texts (widget, tray menu, main window/settings, windows, notifications, error and validation messages) **in English and Polish**.
- Selection in settings: **English / Polski / System** (default **English**; "System" = Polish when the Windows UI language is Polish, otherwise English). A change takes effect immediately, without restart.
- Project documents are written in English.
- Text from outside the app (microphone names from Windows, names the user types, test transcripts) may be in any script. egui's own fonts cover Latin, Greek and Cyrillic; for any other script a Windows font is added as a fallback once text in it is shown (Yu Gothic / Meiryo for Japanese, Microsoft YaHei for Chinese, Malgun Gothic for Korean, Leelawadee UI for Thai, Nirmala UI for Indic scripts, Segoe UI for the rest), so a Latin-only setup loads none.
- The core (configuration, queue, transcription, webhook) **does not return ready-made sentences**, only codes/enums with parameters (e.g. `Problem::ApiKeyMissing`, `StageError { class, http_status, detail, kind }`, where `kind` – no answer, redirect, other – is what retry rules and hints match on, never the wording of `detail`; a `job.json` saved before it existed gets it from the other fields); only the UI layer translates them. This way adding a third language does not touch the logic.
- Texts live in one module (`i18n`): a key enum + a per-language table checked by the compiler (a missing translation = a compile error, not an empty string in the application).
- Independent of the UI language: the transcription language (`language_code` for ElevenLabs), the content sent to the webhook, logs (always in English – easier error searching).

### 6.9 UI stack (technical risk no. 1)
Proposal: `winit` + `egui` (via `eframe` or manual integration) + `tray-icon` + `global-hotkey` (crates from the Tauri ecosystem) in a shared event loop; the widget as a window with `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST` (set via `windows`/`raw-window-handle` if winit does not expose it).

**Phase 0 – spike (throwaway):** one event loop with a tray, a global shortcut, a widget without focus (check in Notepad that typing is not interrupted), a settings window that opens/closes without ending the application, and a measurement of the WASAPI start time. If the egui/eframe integration turns out to be brittle, the alternative: widget and settings in pure Win32 (the `windows` crate) – the choice belongs to the implementer based on the spike, with a short note in the repo.

## 7. Tests
- Unit: configuration validation (all errors at once), job state machine, backoff schedule, error classification (retryable / not), payload construction and UTF-8 escaping, HMAC signature (test vector), `settings.json` migrations.
- Integration: `wiremock` imitating ElevenLabs and the webhook (success, 429, 500, 401, timeout, empty transcription), queue resumption after a "restart" (a new worker instance on the same directory).
- Audio: resampling 48→16/24 kHz on a generated sine (no aliasing – the signal above the new Nyquist is attenuated), correct reading of the `data` chunk offset, recording length after resampling; recording from a real microphone – a manual checklist.
- Manual checklist in the repo: focus, dragging, microphone disconnect, no network → network back, computer restart with a job in the queue.

## 8. Repository and distribution
- Git repo in `<repo>` (not a repository today – to be initialized). The AHK prototype moved to `prototype/` as a reference.
- `cargo build --release`, `windows_subsystem = "windows"`, icon and manifest (DPI-aware, long-path aware, `asInvoker`).
- Output: a single `scribehook.exe`. Installation = copying + enabling autostart in settings.

### 8a. Versioning and releases (user requirement 2026-12-18)
- **Semantic Versioning.** One source of truth: `[workspace.package] version` in the root `Cargo.toml`; every crate inherits it, and the app shows it (About / tray tooltip) via `env!("CARGO_PKG_VERSION")`. Development stays on `0.x`; the first public release is **`1.0.0`**, cut when the desktop app (Plan 2) passes its manual checks.
- **Release = a git tag `vX.Y.Z`** on `main`. The release workflow refuses a tag that does not equal the Cargo version.
- **GitHub Actions**, two workflows on `windows-latest`:
  - `ci.yml` – on push and pull request: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (tests that need a real microphone or Credential Manager stay `#[ignore]`d), colours only in the theme module. Toolchain pinned by `rust-toolchain.toml`. Every run then builds `--release` and attaches `scribehook.exe` with the README as `ScribeHook-<commit>-windows-x64`, a ready-to-run download; the C runtime is linked in, and the run fails if the exe still imports `VCRUNTIME`.
  - `release.yml` – on a `v*` tag: build `--release` for `x86_64-pc-windows-msvc`, package `ScribeHook-X.Y.Z-windows-x64.zip` (`scribehook.exe`, README, LICENSE, CHANGELOG excerpt) plus a `.sha256` file, and publish a GitHub Release with notes taken from `CHANGELOG.md`.
- **Ready to use** = unzip and run: a static CRT (`+crt-static`), no runtime installers, no secrets or personal settings in the package; first run opens settings (§6.6).
- Still non-goals: MSI installer, auto-update, code signing (an unsigned exe shows a SmartScreen warning on first run; documented in the README).

## 9. Decisions left to the implementer
- Modules vs workspace split; the choice of a specific resampler; exact crate versions.
- egui vs pure Win32 for the UI – based on the spike (Phase 0).
- Format of the shortcut field in settings.
- If the spike shows that the WASAPI stream start exceeds ~300 ms even with a pre-opened client: **go back to the user** with the choice "microphone always open (faster, privacy indicator lit)" vs "we accept the delay + an audible signal".

## 10. What next (outside this design)
The user's further iterations are unknown at the time of writing; the architecture assumes: profiles (different shortcuts → different webhooks/languages), additional transcription providers, post-transcription actions (e.g. clipboard), note history.

### 10.1 Colors and themes (user requirement; built-in palettes in Plan 2 Task 19a, downloadable themes later)
- Selectable color themes for the widget and windows, taken from established community palettes. The set (user decision): **Gruvbox** Light and Dark, **Tokyo Night** Day and Night, **Everforest** Light and Night, **Nord** Polar Day and Polar Night (the Nord light variant is built on Snow Storm, the dark on Polar Night). Each maps onto the semantic tokens below and passes the same contrast and status-distance checks as the default theme.
- **Follow system** option (user decision): the user picks one theme for light mode and one for dark mode, independently and from the whole list (e.g. Gruvbox Light by day, Tokyo Night at night; defaults: the light and dark variants of the built-in theme). The app uses the one that matches Windows' app mode (`AppsUseLightTheme` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`). It switches live when Windows changes the mode (the value is read at most once a second: the app, often only in the tray, has no window of its own to receive `WM_SETTINGCHANGE`), and also re-applies the widget's opacity and the tray icon. A fixed variant stays selectable. The built-in default needs a light counterpart to follow the system.
- Groundwork now (Plan 2): the UI never hardcodes colors; every color comes from one theme struct of semantic tokens (background, surface, text, muted text, accent, recording = red, busy = yellow, success = green, error, border). The built-in default theme is just one instance of it, so adding themes later is data, not code changes.
- Later: themes are pure data (a small JSON/TOML palette mapped onto the tokens). Downloaded or imported themes are treated as untrusted input: colors only, validated, no code or remote resources; HTTPS only; a bundled fallback if a theme is invalid or the network is unavailable. Status colors (recording/busy/success/error) must stay distinguishable in every theme.
