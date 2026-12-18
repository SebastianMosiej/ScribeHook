# Manual end-to-end checks

Hardware and network checks that automated tests cannot cover. Run them after changes to
audio capture, the pipeline or delivery, and again for the desktop app (Plan 2).

## Setup

- A USB microphone, your ElevenLabs API key, and Python 3 for the local webhook.
- Build the CLI once: `cargo build --release -p scribehook-dev` in `<repo>`. The examples
  call `scribehook-dev`; use `<repo>\target\release\scribehook-dev.exe` or
  `cargo run -p scribehook-dev --` instead.
- Use a separate data root so your real data is never touched. In PowerShell:

  ```powershell
  $root = Join-Path $env:TEMP "scribehook-check"
  function dev { scribehook-dev --data-root $root @args }
  ```

  Everything below runs as `dev <command>`. Settings, jobs, the archive and logs live in
  `$root`. Delete the folder when you are done.
- Secrets always go to Windows Credential Manager (service `ScribeHook`). The CLI reads a
  secret from stdin (a hidden prompt on a terminal), never from the command line. To keep
  test secrets apart from real ones, add `--secret-service ScribeHook-test` to every
  command; delete them afterwards by setting an empty value.
- The CLI never prints transcript text, secrets or full webhook URLs. Logs are in
  `$root\logs`, one file per day, kept 14 days. `RUST_LOG=debug` is for debugging only
  and is unsafe for secrets: dependencies log URLs and device names at that level.

## One-shot local webhook

Run this in a second terminal. It prints the first JSON body it receives, answers 200 and
exits:

```powershell
python -I -c "import http.server as h
class H(h.BaseHTTPRequestHandler):
    def do_POST(s):
        print(s.rfile.read(int(s.headers['Content-Length'])).decode('utf-8'), flush=True)
        s.send_response(200); s.end_headers()
    def log_message(*a): pass
h.HTTPServer(('127.0.0.1', 8787), H).handle_request()"
```

Start it again before each step that delivers a note.

## Checklist

1. **Configure.** `dev secret set elevenlabs-api-key` (enter your key), then
   `dev secret set destination-url default` with `http://127.0.0.1:8787/hook`.
   Expected: each prints `... stored`.
2. **Validate.** `dev validate`. Expected: only `NoPreferredMicrophone` (and possibly
   warnings such as `WebhookUrlInsecureHttp`); exit code 1 while an Error remains.
3. **List microphones.** `dev devices`. Expected: your USB microphone is listed as
   `connected`, group `neutral`, with an index in the first column.
4. **No preferred microphone.** `dev record 5`. Expected: every connected device is
   printed with its group, exit code 2, no job created.
5. **Prefer the microphone.** `dev devices prefer <index>`, then `dev validate`.
   Expected: no Error remains (exit code 0).
6. **Test the destination.** Start the local webhook, then `dev destinations test default`.
   Expected: `delivered`; the webhook terminal shows JSON containing `"test":true` and
   no real transcript.
7. **Record and deliver.** `dev record 5` and say a sentence (try one with Polish
   diacritics). Expected: `recording for 5 s`, `stopped: <ms> ms`, `job <id>`. Start the
   local webhook, then `dev run`. Expected: `processed <id>`, `delivered <id>`,
   `queue idle`. The webhook prints the JSON: the text is correct with diacritics intact,
   `source`, `duration_sec` and `id` are present. The job folder under `$root\jobs` is
   gone and an entry exists under `$root\archive\<YYYY-MM>\`.
8. **Second destination.** `dev destinations add make second "Second"`, set its URL with
   `dev secret set destination-url second` (a second local port or any webhook you
   control), `dev destinations use second`. Record a note with the first destination
   active, switch to `second` before running `dev run`: Expected: the queued note is still
   delivered to the first destination; a note recorded after the switch goes to `second`.
   `dev destinations list` marks the active one with `*`.
9. **Network loss.** Record a note, disconnect the network (or point the destination at
   an unreachable address), `dev run`. Expected: `retrying <id> at <time>`, and `run`
   waits. Reconnect: the next attempt prints `delivered <id>`. Press Ctrl+C while it waits:
   the CLI exits cleanly and the job stays queued.
10. **Kill during recording.** Start `dev record 20`, kill the process after a few seconds
   (close the terminal or end the task). Then `dev run`. Expected: the interrupted job is
   resumed and delivered (partial audio included).
11. **Unplug mid-recording.** `dev record 20`, unplug the USB microphone after about
    5 s. Expected: the recorder ends with `device-lost: <ms> ms` and a job id. `dev run`
    then delivers the partial recording; the WAV was kept until delivery.
12. **Prepared on start.** `dev record 3` with the microphone plugged in. Expected: no
    delay before `recording for 3 s` beyond device start-up; the device is opened
    (prepared) before the job is created. A failed prepare prints `prepare failed: ...`
    and creates no job.
13. **Live latency.** `dev record 3` prints `live after <n> ms`, measured from the start
    command to the first captured audio (the device is already prepared). Repeat a few
    times: it must stay under 300 ms with the 200 ms capture buffer.
    If it misses, revert the capture buffer to the previous value in `capture.rs` and
    re-measure before continuing.
14. **Reuse after stop.** Record twice in a row (`dev record 3`, then `dev record 3`).
    Expected: both succeed without replugging, each prints its own job id. The desktop
    app must additionally record several times in one session.
15. **Archive cleanup.** Lower `archive.max_entries` in `$root\settings.json` (for example
    `1`) with several archived notes, then `dev archive-cleanup`. Expected:
    `deleted N of M archive entries`, the oldest entries removed.
16. **Logs.** Open the newest file in `$root\logs`. Expected: English text, no ANSI
    escapes, no API key, no webhook URL (hosts only), no transcript text.
17. **Clean up.** Remove `$root`, and delete test secrets with an empty value
    (`dev secret set destination-url default` then press Enter on an empty line).

## Pass criteria

All steps behave as written. Record any deviation, with the CLI output, before merging a
change that touches audio, the pipeline or delivery.
