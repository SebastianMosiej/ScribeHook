# ScribeHook

ScribeHook is a Windows tray app: a hotkey records a voice note, ElevenLabs transcribes
it, and the transcript is POSTed to a webhook (Make, Zapier, n8n, a Discord, Slack or
Microsoft Teams channel, or any generic endpoint).

- `crates/scribehook-app`: the desktop app (`scribehook.exe`): tray, widget, settings.
- `crates/scribehook-core`: recording, transcription, delivery, queue, settings, secrets.
- `crates/scribehook-dev`: the `scribehook-dev` command-line tool for development.

## Installing

Windows 10/11 x64. Unzip the release archive anywhere you like (for example
`%LOCALAPPDATA%\Programs\ScribeHook`) and run `scribehook.exe`. There is no installer and
no administrator rights are needed.

The exe is not code-signed, so Windows SmartScreen may say "Windows protected your PC" on
the first start. Check the archive against its `.sha256` file from the release page first:

```powershell
(Get-FileHash .\ScribeHook-X.Y.Z-windows-x64.zip -Algorithm SHA256).Hash
```

If the hash matches, choose **More info → Run anyway**. The hash only shows that the
download is intact; run the app only if you trust the release page.

To try a build that is not released yet, open its run in the repository's **Actions** tab
(signed in to GitHub) and download `ScribeHook-<commit>-windows-x64` under **Artifacts**:
the same `scribehook.exe`, built from that commit, without a `.sha256` file. GitHub
keeps it for 90 days.

## First run

The settings window opens with a list of everything that is still missing. Fix them in any
order:

1. **Microphones:** mark at least one microphone as **Prefer**. Recording uses the first
   connected preferred microphone, counting from the top; the level bar shows it hears you.
2. **Transcription:** paste your ElevenLabs API key and pick the language and quality.
   **Test ElevenLabs** records a few seconds and shows the text; nothing is saved or sent.
3. **Destinations:** choose the kind (Generic, Make, Zapier, n8n, Discord, Slack,
   Microsoft Teams), paste the webhook URL and, if you want signed requests, a secret
   (see below). A Discord, Slack or Teams channel gets the text only; a note too long for
   one message (2000 characters on Discord) arrives as several, marked (1/3), (2/3)…
   **Test** sends a payload with `"test": true`.
   ScribeHook always sends POST: in n8n set the Webhook node's **HTTP Method** to POST
   (it defaults to GET, which answers 404). n8n's Test URL (`/webhook-test/`) takes one
   request after **Listen for test event**; notes need the Production URL (`/webhook/`)
   with the workflow active.
4. **General:** the shortcut (default **Ctrl+Alt+R**; a Ctrl+Alt shortcut that types a
   character with the current keyboard layout, such as Ctrl+Alt+S for "ś" on a Polish
   one, is flagged, since no program would get that character while the app runs), the
   UI language (English, Polski or System), the theme, and whether the app starts with Windows, starts in the tray (with a
   notice that it is running, which can be turned off) and stays in the tray when you close
   the window.

Press **Save**. Settings take effect at once, without a restart.

## Using it

- Press the shortcut anywhere: a small widget appears (it never takes the keyboard focus
  from what you are typing). `● REC` means it is recording. Press the shortcut again or
  **Stop & send** to finish, or **Discard** to throw the note away.
- The note is transcribed and delivered in the background, so you can record the next one
  at once. If the network or a service is down, the note waits in the queue and is
  retried; a recording is never deleted because something failed.
- The tray icon shows the state: recording, processing, low disk space (amber) or failed
  notes (red). Failed notes still waiting after the reminder days also bring a reminder
  notice once a day. Its menu:
  **Record / Stop & send**, the queue with **Retry all** and **Open folder**,
  **Settings…**, **Open log**, **Reset widget position** and **Quit**.
- The **Status** tab lists waiting and failed notes and why they failed.
- Behind a proxy, ScribeHook uses the proxy set in Windows (Settings → Network → Proxy,
  a fixed address; a setup script is not read). The `HTTPS_PROXY` and `NO_PROXY`
  environment variables override it. A change of the proxy (another network, a VPN)
  applies to the next request, without a restart.

### Themes

ScribeHook Light and Dark (the defaults), Gruvbox Light and Dark, Tokyo Night Day and
Night, Everforest Light and Night, Nord Polar Day and Polar Night. Theme names are proper
names and are not translated. In **General → Theme** choose **Follow Windows**, with one
theme for Windows' light mode and one for its dark mode, or **Always use one theme**.

## Where data lives

Everything is under `%LOCALAPPDATA%\ScribeHook`:

- `settings.json`: settings, without secrets;
- `jobs\`: the queue (recordings being processed, waiting or failed); the folder can be
  moved in the **Storage** tab;
- `archive\`: delivered notes (`audio.wav`, `transcript.txt`, `meta.json`), kept for 30
  days or 500 entries by default, whichever limit is reached first;
- `logs\`: one log file per day, 14 days kept. Logs never contain secrets or transcript
  text, and show only the host of the webhook URL.

The API key and each destination's URL and secret are stored in Windows Credential Manager
(Generic credentials named `ScribeHook:…`), never in a file.

When free space falls below the warning threshold (default 2 GB) the tray turns amber and a
notification offers **Open archive**. Below the block threshold (default 500 MB) no new
recording starts, and a recording in progress is stopped and queued. In the **Storage** tab
the block can instead be twice the longest recording at the current quality. Nothing is
ever deleted to make space.

## Verifying the signature in n8n

When a destination has a secret, every request carries two headers:

- `X-ScribeHook-Timestamp`: Unix time in seconds;
- `X-ScribeHook-Signature`: `sha256=` followed by the lowercase hex HMAC-SHA256 of
  `<timestamp>.<raw body>` with the secret as the key.

The signature covers the body exactly as sent, so check it against the raw bytes, not
against JSON that n8n has parsed and serialised again. In the **Webhook** node turn on
**Options → Raw Body**, then add a **Code** node. On self-hosted n8n, allow the module
with `NODE_FUNCTION_ALLOW_BUILTIN=crypto`. Recent n8n versions also block `$env` in Code
nodes by default: either allow it with `N8N_BLOCK_ENV_ACCESS_IN_NODE=false`, or read the
secret from an n8n credential instead.

```javascript
const crypto = require('crypto');
const secret = $env.SCRIBEHOOK_SECRET;                // or n8n credentials
const item = $input.first();
const headers = item.json.headers;
const timestamp = headers['x-scribehook-timestamp'];
const raw = await this.helpers.getBinaryDataBuffer(0, 'data');
const expected = 'sha256=' + crypto.createHmac('sha256', secret)
  .update(timestamp + '.').update(raw).digest('hex');
const given = headers['x-scribehook-signature'] || '';
const fresh = Math.abs(Date.now() / 1000 - Number(timestamp)) < 300;
if (!fresh || given.length !== expected.length ||
    !crypto.timingSafeEqual(Buffer.from(given), Buffer.from(expected))) {
  throw new Error('bad signature');
}
return [{ json: JSON.parse(raw.toString('utf8')) }];
```

Rejecting old timestamps (here five minutes) limits how long a captured request can be
replayed.
Every note also carries `id` and an `Idempotency-Key` header with the same value (a chat
note split into several messages sends `<id>-1`, `<id>-2`… instead): a note that is
retried after a timeout may arrive twice, so skip an `id` you have already seen.
A workflow that answers only when it has finished (n8n's "When last node finishes", a
Make webhook response after a long step) can take longer than the 30 seconds a webhook
gets by default: raise **Wait for an answer** on the **Webhooks** tab. With no answer in
time the note is sent again only 10 minutes later.
A Google Apps Script web app answers with a redirect after it has run: turn on **Follow
redirects** for that webhook.

## Uninstalling

1. In **General**, turn off **Start with Windows**, press **Save**, then **Quit** from the
   tray menu.
2. Delete the folder you unzipped the exe into, and `%LOCALAPPDATA%\ScribeHook` (this
   deletes your archive and any notes still in the queue).
3. In Credential Manager → Windows Credentials, remove every Generic credential whose name
   starts with `ScribeHook:`.
4. Remove the notification registration, and the start entry in case the exe was deleted
   while **Start with Windows** was still on:

   ```powershell
   reg delete "HKCU\Software\Classes\AppUserModelId\ScribeHook" /f
   reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v ScribeHook /f
   ```

   Either command may report that the key or value does not exist; that is fine.

## Building

Windows 10/11 x64 only. You need:

- the Rust toolchain, pinned by `rust-toolchain.toml` (installed automatically by rustup),
- the MSVC build tools (Visual Studio Build Tools, "Desktop development with C++"),
- CMake, which `aws-lc-sys` needs to build rustls.

```powershell
cargo build --workspace
cargo test --workspace
cargo build --release -p scribehook-app    # target\release\scribehook.exe
```

The tests need no network, microphone or credentials. The few that would touch real
hardware or Credential Manager are `#[ignore]`d (the latter use a throwaway
`ScribeHook-test` service).

## Developer CLI

```powershell
cargo run -p scribehook-dev -- --help
```

The CLI has safe development defaults: its data (settings, jobs, archive, logs) goes to
`%LOCALAPPDATA%\ScribeHook-dev` unless you pass `--data-root`, and its secrets to the
`ScribeHook-dev` Credential Manager service unless you pass `--secret-service`. It never
touches the app's own data or secrets by default.

Hardware and network scenarios are in [docs/manual-checks.md](docs/manual-checks.md), and
the desktop app's checks in its [Desktop app](docs/manual-checks.md#desktop-app) section.
