# Manual end-to-end checks

Hardware and network checks that automated tests cannot cover. Run them after changes to
audio capture, the pipeline or delivery, and again for the desktop app.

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
- A secret value is read from stdin: a hidden prompt on a terminal, or one line from a pipe:
  `"value" | devin secret set elevenlabs-api-key`. Empty or whitespace-only input is an error, and surrounding whitespace is trimmed (in PowerShell 5.1, piped secrets must be ASCII; API keys and URLs are); remove a secret
  with `dev secret delete <name> [<id>]`. Names: `elevenlabs-api-key`, `destination-url
  <id>`, `destination-secret <id>`.
- The CLI never prints transcript text, secrets or full webhook URLs. Logs are in
  `$root\logs` (see step 16). For debugging only, `$env:RUST_LOG = "debug"` raises the log
  level. Privacy caps always apply on top of it: WASAPI stays off, and the HTTP, TLS and
  credential-store crates stay at `warn`, so device names and URLs are not logged.
  Remove it with `Remove-Item Env:RUST_LOG`.
- Never run `run` while `record` is recording in the same data root: `run` would treat
  the live recording as a crashed one and repair, send and remove it while it is still
  being written. Nothing locks the data root yet.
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
     key, now fixed) is retried by `dev run` (configuration failures) or
     `dev run --retry-failed`; `run` exits with code 1 while failed jobs remain.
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
