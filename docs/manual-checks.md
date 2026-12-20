# Manual end-to-end checks

Hardware and network checks that automated tests cannot cover. Run them after changes to
audio capture, the pipeline or delivery. The desktop app has its own checklist in
[Desktop app](#desktop-app).

## Setup

- A USB microphone, your ElevenLabs API key, and Python 3 for the local webhook.
- Shell: PowerShell (5.1 or 7). `cmd` is not supported.
- Build the CLI once in `<repo>`: `cargo build --release -p scribehook-dev`.
- Without `--data-root` the CLI uses a development data root,
  `%LOCALAPPDATA%\ScribeHook-dev`, never the app's `%LOCALAPPDATA%\ScribeHook`. These
  checks go further and use a throwaway root under `%TEMP%`. Define two small wrappers
  (full exe path, no `--secret-service`, so the safe default applies):

  ```powershell
  $exe  = "<repo>\target\release\scribehook-dev.exe"
  $root = Join-Path $env:TEMP "scribehook-check"
  $port = 8787                                    # local webhook port
  function dev   { & $exe --data-root $root @args }          # secret prompt on a terminal
  function devin { $input | & $exe --data-root $root @args }  # takes the value from the pipe
  ```

  Everything below runs as `dev <command>`. Check exit codes with `$LASTEXITCODE`. Exit
  code 2 means "no preferred microphone" for `record`, but it is also the code clap uses
  for a usage error; read the message.
- Secrets live in Windows Credential Manager. The CLI uses the development service
  `ScribeHook-dev` by default and prints the service for every command that touches
  secrets. The real `ScribeHook` service (the app's) is only used if you pass
  `--secret-service ScribeHook` explicitly; do not, while testing.
- A secret value is read from stdin: a hidden prompt on a terminal, or one line from a
  pipe: `"value" | devin secret set elevenlabs-api-key`. Empty or whitespace-only input is
  an error, and surrounding whitespace is trimmed (in PowerShell 5.1, piped secrets must be
  ASCII; API keys and URLs are); remove a secret with `dev secret delete <name> [<id>]`. Names: `elevenlabs-api-key`, `destination-url
  <id>`, `destination-secret <id>`.
- The CLI never prints transcript text, secrets or full webhook URLs. Logs are in
  `$root\logs` (see step 16). For debugging only, `$env:RUST_LOG = "debug"` raises the log
  level. Privacy caps always apply on top of it: WASAPI stays off, and the HTTP, TLS and
  credential-store crates stay at `warn`, so device names and URLs are not logged.
  Remove it with `Remove-Item Env:RUST_LOG`.
- Never run `run` while `record` is recording in the same data root: `run` would treat
  the live recording as a crashed one and repair, send and remove it while it is still
  being written. Both now hold the folder's `.scribehook.lock`, so the second one is
  refused ("the working folder is used by another ScribeHook process"), as is either
  one while the app runs on that folder.
- Ctrl+C in `run` exits between jobs; it does not interrupt a request that is already in
  flight.

## One-shot local webhook

Run this in a second terminal. It prints the first JSON body it receives, answers 200 and
exits. Start it again before each step that delivers a note. Set `$port` the same in both
terminals (or edit the number in the script and in the URL you store).

```powershell
$port = 8787
python -I -c "import http.server as h
class H(h.BaseHTTPRequestHandler):
    def do_POST(s):
        print(s.rfile.read(int(s.headers['Content-Length'])).decode('utf-8'), flush=True)
        s.send_response(200); s.end_headers()
    def log_message(*a): pass
h.HTTPServer(('127.0.0.1', $port), H).handle_request()"
```

## Checklist

1. **Configure.** `"<your key>" | devin secret set elevenlabs-api-key` (or run `dev secret
   set elevenlabs-api-key` and type it at the hidden prompt). This is the one place you
   enter your key; it is stored in the dev service. Then
   `"http://127.0.0.1:$port/hook" | devin secret set destination-url default`.
   Expected: each prints `... stored`.
2. **Validate.** `dev validate`. Expected: only `NoPreferredMicrophone` (and possibly
   warnings such as `WebhookUrlInsecureHttp`); `$LASTEXITCODE` is 1 while an Error remains.
3. **List microphones.** `dev devices`. Expected: your USB microphone is listed as
   `connected`, group `neutral`, with an index in the first column.
4. **No preferred microphone.** `dev record 5`. Expected: every connected device is
   printed with its group and `$LASTEXITCODE` is 2; no job is created.
5. **Prefer the microphone.** `dev devices prefer <index>`, then `dev validate`.
   Expected: no Error remains (`$LASTEXITCODE` 0).
6. **Test the destination.** Start the local webhook, then `dev destinations test default`.
   Expected: `delivered`; the webhook terminal shows JSON containing `"test":true`.
7. **Record and deliver.** `dev record 5` and say a sentence (try one with Polish
   diacritics). Expected: `prepared <device>`, `live after <n> ms; recording for 5 s`,
   `stopped: <ms> ms`, `job <id>`. Start the local webhook, then `dev run`. Expected:
   `processed <id>`, `delivered <id>`, `queue idle`, `pending=0 failed=0`. The webhook
   prints the JSON: the text is correct with diacritics intact, and `source`,
   `duration_sec` and `id` are present. The job folder under `$root\jobs` is gone and an
   entry exists under `$root\archive\<YYYY-MM>\`.
8. **Second destination.** In order:
   1. `dev destinations add generic second "Second"`, then store a URL for it with a second
      local port (`"http://127.0.0.1:8788/hook" | devin secret set destination-url second`).
   2. With `default` still active, `dev record 5`.
   3. `dev destinations use second`.
   4. Start the webhook listener for `default` (port `$port`) and run `dev run`.
   5. Expected: the first server receives the note, because a queued job keeps the
      destination it was recorded for. Record another note now: it goes to `second`
      (start a listener in a terminal where you first set `$port = 8788`). `dev destinations list` marks the active one with `*`.
9. **Failures and retry.** Two separate cases:
   - Transcription failure: record a note, turn the network off, `dev run`. Expected:
     `retrying <id> at <time>` and `run` waits. Turn the network on: the next attempt
     prints `delivered <id>` (with the local webhook listening).
   - Delivery failure: record a note, leave the webhook stopped, `dev run`. Expected:
     `retrying <id> at <time>`. Start the webhook before the retry time: `delivered <id>`.
   - In either case, press Ctrl+C while `run` waits: it exits cleanly and the job stays
     queued; `dev run` picks it up again. A note that ended `failed` (for example a wrong
     key, now fixed) is retried once by the next `dev run` (configuration failures),
     after that only by `dev run --retry-failed`; `run` exits with code 1 while failed jobs remain.
10. **Kill during recording.** Start `dev record 20`, kill the process after a few seconds
    (end the task or close the terminal). Then `dev run`. Expected: the interrupted job
    is resumed and delivered (partial audio included).
11. **Unplug mid-recording.** `dev record 20`, unplug the USB microphone after about 5 s.
    Expected: `device-lost: <ms> ms` and a job id. `dev run` then delivers the partial
    recording; the WAV was kept.
12. **Prepared on start.** `dev record 3`. Expected: the `prepared <device>` line appears
    before the job is created and recording starts; a failed prepare prints `prepare
    failed: ...` and creates no job.
13. **Live latency.** `dev record 3` prints `live after <n> ms`. The time is measured from
    sending Start, so it is a slight overestimate. Repeat 10 times: it must stay under
    300 ms with the 200 ms capture buffer. If it misses, revert `BUFFER_HNS` in
    `crates/scribehook-core/src/audio/capture.rs` (currently 2_000_000, i.e. 200 ms) to the
    device's default period: pass `default_period` alone as `buffer_duration_hns` (drop the
    `BUFFER_HNS.max(...)`), as in the original spike, then re-measure.
14. **Reuse after stop.** Record twice in a row (`dev record 3`, then `dev record 3`).
    Expected: both succeed without replugging, each prints its own job id.
15. **Archive cleanup.** Produce several entries by repeating steps 7 (record, run) three
    or more times. Set `"max_entries": 1` under `archive` in `$root\settings.json`, then
    `dev archive-cleanup`. Expected: `deleted N archive entries` (N = the entries over the
    limit); the oldest are gone.
16. **Logs.** Open the newest file in `$root\logs` (`scribehook.<YYYY-MM-DD>.log`, one per
    day, 14 kept). Expected: English text, no ANSI escapes, no API key, no full webhook URL
    (at most `scheme://host/…`), no transcript text.
17. **Clean up.** Remove `$root` (`Remove-Item -Recurse -Force $root`) and delete every dev
    secret you stored: `dev secret delete elevenlabs-api-key`, and for every destination
    used (`default`, `second`, ...) both `dev secret delete destination-url <id>` and
    `dev secret delete destination-secret <id>`.

## Pass criteria

All steps behave as written. Record any deviation, with the CLI output, before merging a
change that touches audio, the pipeline or delivery.

## Results

| Date | Steps | Result | Notes |
|---|---|---|---|
| 2026-12-18 | 1–8 | ✅ pass | Configure, validate, devices, no-preferred refusal, prefer, test destination, record + deliver, second destination. |
| — | 9–17 | pending | Failures and retry, kill/unplug, prepare, latency, reuse, archive cleanup, logs, clean-up. |

## Desktop app

Checks for `scribehook.exe`. Build it with `cargo build --release -p scribehook-app` and
run `target\release\scribehook.exe`. The app uses the real data root
`%LOCALAPPDATA%\ScribeHook` and the `ScribeHook` Credential Manager service; back up
`settings.json` first if you have one you want to keep. A local webhook from
[One-shot local webhook](#one-shot-local-webhook) is enough as a destination
(`http://127.0.0.1:8787/hook`; the http warning is expected).

The settings file can appear on a first run before any Save (a tab change or a window
move writes it), so do not assume it is absent.

### Desktop checklist

Each check gives the expected result after the arrow.

- **D1** ✅ Press the shortcut while typing in Notepad → the widget appears; no typed key is
  lost and Notepad keeps the focus.
- **D2** ✅ Click **Stop & send**, and in another run **Discard**, while typing → Notepad
  keeps the focus.
- **D3** ✅ Drag the widget while typing → it moves; Notepad keeps the focus.
- **D4** ✅ The widget is not in the taskbar or in Alt+Tab.
- **D5** ✅ Privacy indicator: the microphone icon (including the tray overflow) is lit only
  during `● REC` and while the **Microphones** tab is open, off otherwise.
- **D6** ✅ Scaling and monitors:
  - at 125 % and 150 % scaling the widget and windows have sensible sizes;
  - a window dragged between monitors at 100 % and 150 % keeps a sensible size;
  - a window left on a second monitor that is then unplugged comes back on the primary
    monitor.
- **D7** ✅ Microphones:
  - a preferred microphone is set but none is connected; with the main window hidden,
    press the shortcut → a window lists the devices, without taking the focus, in the UI
    language; the shortcut again brings the same window to the front; **Microphone
    settings** opens the **Microphones** tab;
  - no preferred microphone is set at all → the shortcut opens the **Status** tab with the
    problem list instead;
  - unplug the microphone during `● REC` → the partial note is kept and queued, and
    delivered later.
- **D8** ✅ Low disk space:
  - set the warning threshold above the current free space and Save → within seconds
    the icon turns amber and one notice with **Open archive** appears; a second notice
    comes only after a day or a restart;
  - set the block above the free space → the icon turns red and the shortcut opens the
    refusal window (also with the main window hidden, without taking the focus);
  - during a recording, raise the block above the free space → the recording stops by
    itself and is queued, with a notice.
- **D9** ✅ Switch the language PL ↔ EN ↔ System without a restart → the tray menu, widget,
  windows (including the missing-microphone and refusal windows) and notifications change.
- **D10** ✅ Start with Windows:
  - turn it on → the `ScribeHook` value under
    `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` holds the quoted exe path (check
    with `reg query`); turn it off → the value is gone;
  - with it on, sign out and in → the app is in the tray only;
  - move the exe, start it once → the Run entry points to the new place;
  - with **Start minimized** and a settings problem, the window still opens.
- **D11** ✅ Second start (also while the window is hidden, and while recording) → the
  first instance's window comes up; no second tray icon, no second log.
- **D12** ✅ Closing and quitting:
  - ✕ hides to the tray; recording and the widget keep working; a tray double-click or a
    second start brings the window back;
  - with **Closing the window keeps the app running in the tray** off, ✕ quits;
  - the quit question appears with a recording, with waiting recordings and with unsaved
    changes, and not otherwise;
  - quit during a recording → after a restart the note is delivered.
- **D13** ✅ **Test ElevenLabs** → the text is shown; no job, no archive entry, no webhook
  call. Before a start, create an empty folder `scribehook-test-check` in `%TEMP%` → it is
  gone after the start, and the log says "leftover test recordings deleted".
- **D14** **Test** for each destination kind; switch the active destination with a note in
  the queue → that note goes to the old destination. For Discord, Slack and Microsoft
  Teams: a note arrives as a channel message; a note longer than one message (on
  Discord 2000 characters, about 2–3 minutes of speech) arrives as several, marked
  (1/n), (2/n)… in order with nothing missing, and a spoken "at everyone" pings nobody.
- **D15** Network:
  - turn the network off, record a note → it waits in the queue; turn the network on →
    it is delivered without a restart;
  - restart the computer with a note in the queue and no network → it is delivered after
    the start, once the network is back;
  - set a proxy in Windows settings (or `HTTPS_PROXY`) that the network requires → the
    ElevenLabs test and a delivery go through it; turn the Windows proxy off again while
    the app runs → the next request goes direct, without a restart.
- **D16** ✅ Themes:
  - switch Windows between light and dark mode while the app runs, also with the main
    window hidden → the windows, widget and tray follow within about a second;
    **Always use one theme** ignores the switch; the choice survives a restart;
  - in each theme family (ScribeHook, Gruvbox, Tokyo Night, Everforest, Nord; light and
    dark), the two dialogs, the widget text and the tray's blue, amber and red dots are
    readable and distinct; a light theme on a dark taskbar still shows a visible icon;
  - a theme change does not move or resize the widget or the windows.

Also check:

- **Notifications:** a toast for a delivery (with **Notify when a note is delivered** on)
  and for a failure, in the UI language.
- **Deleting on the Status tab:** click Delete next to a failed recording → the button turns
  into `Delete? No Yes`, and pointing at them shows the full question; Escape, a click
  elsewhere, or another tab turns it back into Delete; a double-click on Delete leaves it
  open; Yes deletes the recording. The same for an archived note, Clear archive, Delete all
  failed, and Delete on the Webhooks tab (its question says how many queued recordings move).
- **Wait for an answer:** point a webhook at one that answers only after 40 s, with the
  wait at 30 s → the note fails with "may have arrived" and is retried after about 10
  minutes; raise the wait to 60 s → the next note is delivered.
- **Follow redirects:** a webhook that answers 302 to another host (a Google Apps Script
  web app) → with the option off the note fails with the redirect hint and is not resent
  on Save or a restart; with it on and **Retry**, it is delivered. A URL missing its
  closing `/` or using `http://` (302 on the same host) still fails, with the same hint.
- **Microphone names:** a device name in another script (rename one in Windows sound
  settings to e.g. `마이크` or `マイク`) shows its characters, not boxes, in the
  Microphones tab, the widget and the missing-microphone window. A long name is cut with
  "…" and the level bars of all rows line up. Plug the preferred headset into another USB
  port → it is still used and stays preferred.
- **Folders behind a link:** a working folder on a `subst` drive or a junction that points
  to a network share is refused like a share; a folder inside iCloud Drive, Box or another
  sync client warns that it is synced; a folder named `Box` elsewhere does not.
- **Moving the queue:** change the working folder to another disk with a few notes
  queued; while it moves, press the shortcut a few times → nothing starts, then or after
  the move, each press shows a "Not recording" notice that the queue is moving, and the
  tray's Record item is greyed out; the next press after the move records normally.
- **A recording that cannot be queued:** record a short note while another program holds
  its `job.json` open without sharing (for example a PowerShell
  `[IO.File]::Open(path, 'Open', 'Read', 'None')`) → after about 30 seconds a "Recording
  not queued yet" notice; release the file → the note is queued within minutes, or at
  the next start.
- **Settings a newer version wrote:** close the app, set `"schema_version": 99` in
  `settings.json` → after a start, a notice says the settings come from a newer version,
  and Save shows that they are not overwritten; the file is unchanged. Put back `2`.
- **Settings partly understood:** close the app, set `"quality": "khz96"` in
  `settings.json` → after a start, a notice says some settings were not understood; the
  other settings are kept and a `settings.json.corrupt-…` copy sits next to the file;
  a second start without a save adds no second copy.
- **Start in the tray:** with **Start minimized** on, a start shows no flash of the
  settings window and a toast that ScribeHook is running, naming the shortcut; with
  **Notify when started in the tray** off, no toast.
- **Failed reminder:** make a note fail (wrong API key) → the icon turns red. Set the
  reminder to 1 day and wait a day, or edit `first_failure_at` in its `job.json` while
  the app is closed → after a start: one reminder notice (the icon stays red).
- **Revalidation:** delete the API key in Credential Manager → within 5 minutes, or when
  the main window opens, the problem banner shows it and the shortcut opens the
  **Status** tab; restore the key → the banner clears.
- **Window positions:** the widget, the main window (place, size, last tab) and the
  missing-microphone window come back after a restart; the widget's **first** drag of a
  run is remembered; a window maximised at quit comes back at its normal size;
  **Reset widget position** moves the widget to the corner, and it stays there after a
  restart; with a read-only `settings.json` no position is written (the log says so). A
  move within half a second before the process is killed is lost by design.
- **A work folder past 260 characters:** set the work folder to a folder nested deeper
  than 260 characters (made with nested folders) and set the block threshold above the
  free space → the icon turns red and the shortcut is refused, as with a short path; on a
  path inside OneDrive, the cloud-folder warning still shows.
- **A Bluetooth headset after a quiet period:** leave a paired Bluetooth headset idle for a
  few minutes (no audio playing), make it the preferred microphone, press the shortcut and
  speak → the recording starts (the widget may wait a second or two for it) and the note
  is transcribed; no "microphone not responding". A stop pressed while the widget still
  says it is starting takes effect once the audio starts.
- **A shortcut that types a character:** with the Polish (programmer's) layout (add it
  in the Windows language settings if needed) active, set the
  shortcut to `Ctrl+Alt+S` → the General tab warns that it types "ś"; `Ctrl+Alt+R` and
  `Ctrl+Alt+Win+S` show no warning.
- **A preferred headset in another port:** with a USB headset without a serial number
  Preferred, move it to another port (or dock) and press the shortcut → nothing records;
  the missing-microphone window names it as having the preferred microphone's name and
  offers **Make it preferred**, which opens the Microphones tab with it Preferred and
  unsaved; after Save the shortcut records from it.
- **A working folder in use:** with the app running, `scribehook-dev run --data-root`
  pointing at the app's data folder → refused, the folder is used by another ScribeHook
  process; the app keeps working. With `scribehook-dev run` holding another folder,
  choosing that folder as the working folder → "Another ScribeHook … uses this folder",
  nothing moves. While the app runs, its working folder cannot be renamed or deleted
  (the lock file is open); after it quits the lock file is gone.
- **Job files a newer version wrote:** close the app with two notes queued; in one
  `job.json` set `"state": "maybe_delivered"`, in the other write `{ broken` → after a start
  the first shows as failed (Retry and Delete work) and the Status tab says that 1
  recording could not be read; both folders are still there.
- **Grouped failure notices:** with a few notes failed, set a wrong API key and
  **Retry all** → one "Notes not delivered" notice that names the number
  of notes, not one per note.
- **Panic (debug build only):** a forced panic logs its location only, without the
  message, and shows one notice.
- **Logs:** as step 16, for the newest file in `%LOCALAPPDATA%\ScribeHook\logs`.

### Desktop results

| Date | Checks | Result | Notes |
|---|---|---|---|
| 2026-12-19 | D1 | ✅ pass | Widget appears while typing in Notepad; no lost keys, focus kept. |
| 2026-12-19 | D2 | ❌ fail | **Stop & send** was off-screen: a long microphone name pushed the buttons past the widget's edge. Fixed in `022e35d`; to be rerun. |
| 2026-12-19 | D2 | ✅ pass | Rerun after the fix: both buttons visible; Notepad keeps the focus on **Stop & send** and **Discard**. |
| 2026-12-19 | D3 | ✅ pass | The widget moves while typing; Notepad keeps the focus. |
| 2026-12-19 | D4 | ✅ pass | The widget is not in the taskbar or Alt+Tab. |
| 2026-12-19 | D5 | ✅ pass | Microphone icon lit during recording and on the Microphones tab, off when idle. |
| 2026-12-19 | D6 | ✅ pass | Sizes at 125 % and 150 %, moving between monitors, and the return to the primary monitor after unplugging. |
| 2026-12-19 | D7 | ✅ pass | Missing-microphone window, no preferred microphone (Status tab), and unplugging during a recording. |
| 2026-12-19 | D9 | ✅ pass | After `627cca1` (tab names wrapped after a narrow first layout) and `fe2ebd0` (Polish tab Webhooki). |
| 2026-12-19 | D8 | ❌ fail | Warning seen (log, amber). A block raised during a recording did not stop it: the recorder kept the block it started with. Fixed in `800955b`; also no settings check mid-typing (`aae423c`) and low space shown among the problems (`530d139`). Notices not shown: Windows notifications are off on this PC. To be rerun. |
| 2026-12-19 | D8 | ✅ pass | Rerun after the fixes: warning, block and a recording stopped by a raised block. Notices not checked (Windows notifications off). |
| 2026-12-19 | D11 | ✅ pass | A second start while recording brought up the first instance's window; the recording went on; one tray icon; the second start logged nothing. |
| 2026-12-19 | D10 | ✅ pass | Run entry with the quoted path on and gone off; tray only after sign-in; entry follows a moved exe; the window opens with a settings problem. |
| 2026-12-19 | D12 | ✅ pass | ✕ hides or quits per the option; the quit question only with work left; a note recorded at quit is delivered after the restart. |
| 2026-12-19 | D13 | ✅ pass | Test transcription shown with no job, archive entry or webhook call; the leftover test folder was removed at start. |
| 2026-12-19 | D16 | ✅ pass | After `05e4659`: selected tabs and destinations kept the normal text color on the highlight in every theme. |
| — | D14–D15 | pending | |
| — | Also check | pending | |
