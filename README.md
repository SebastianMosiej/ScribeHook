# ScribeHook

ScribeHook is a Windows tray app: a hotkey records a voice note, ElevenLabs transcribes
it, and the transcript is POSTed to a webhook (Make, Zapier, n8n or any generic endpoint).

## Status

The core library and a developer CLI work and are tested; the tray app is not built yet.
Until then, the CLI is the way to try the whole flow end to end.

- `crates/scribehook-core`: recording, transcription, delivery, queue, settings, secrets.
- `crates/scribehook-dev`: the `scribehook-dev` command-line tool.

## Building

Windows 10/11 x64 only. You need:

- the Rust toolchain, pinned by `rust-toolchain.toml` (installed automatically by rustup),
- the MSVC build tools (Visual Studio Build Tools, "Desktop development with C++"),
- CMake, which `aws-lc-sys` needs to build rustls.

```powershell
cargo build --workspace
cargo test --workspace
```

The tests need no network, microphone or credentials. The few that would touch real
hardware or Credential Manager are `#[ignore]`d (the latter use a throwaway
`ScribeHook-test` service).

## Trying it

```powershell
cargo run -p scribehook-dev -- --help
```

The CLI has safe development defaults: its data (settings, jobs, archive, logs) goes to
`%LOCALAPPDATA%\ScribeHook-dev` unless you pass `--data-root`, and its secrets to the
`ScribeHook-dev` Credential Manager service unless you pass `--secret-service`. It never
touches the app's own data or secrets by default.
Hardware and network scenarios are in [docs/manual-checks.md](docs/manual-checks.md).
