# ScribeHook

ScribeHook is a Windows tray app: a hotkey records a voice note, ElevenLabs transcribes
it, and the transcript is POSTed to a webhook (Make, Zapier, n8n or any generic endpoint).

## Status

Plan 1 is done: the core library (`crates/scribehook-core`) and a developer CLI
(`crates/scribehook-dev`) for manual end-to-end checks. The desktop app is planned next.

## Building

Windows 10/11 x64 only. You need:

- the Rust toolchain, pinned by `rust-toolchain.toml` (installed automatically by rustup),
- the MSVC build tools (Visual Studio Build Tools, "Desktop development with C++"),
- CMake, which `aws-lc-sys` needs to build rustls.

```powershell
cargo build --workspace
cargo test --workspace
```

## Manual checks

Hardware and network scenarios are in [docs/manual-checks.md](docs/manual-checks.md).
Run the CLI with `cargo run -p scribehook-dev -- --help`.
