# Contributing to S²

Contributions are welcome, especially OS/distro audits, sub-adapters for Linux compositors or init systems, FreeBSD desktop support, and macOS porting work. See [docs/adapters/README.md](docs/adapters/README.md) for current platform coverage and open contribution gaps, and [docs/adapters/ADAPTER_PLAYBOOK.md](docs/adapters/ADAPTER_PLAYBOOK.md) for the step-by-step audit and adapter guide (including copy-paste prompts for coding agents).

## Prerequisites and workspace setup

S² depends on the sibling [LinqR](https://github.com/sylin-org/LinqR) workspace checked out next to `s2`, and requires Rust `1.89+` (Edition 2024, Cargo `resolver = "3"`):

```bash
git clone https://github.com/sylin-org/LinqR.git
git clone https://github.com/sylin-org/s2.git
cd s2
```

Platform-specific setup notes:
- Linux / NixOS: install Rust `1.89+` via `rustup` (or a Nix dev shell with `rustc >= 1.89`). Static portable builds use `rustup target add x86_64-unknown-linux-musl`.
- FreeBSD: install Rust `1.89+` (`pkg install rust` or `rustup`) and build natively with `cargo build --release -p s2-cli`. `./scripts/install.sh` uses POSIX `/bin/sh` and does not require `bash`.
- Windows: install Rust `1.89+` via `rustup` and build with `cargo build --release -p s2-cli` or `.\scripts\install.ps1`.

## Engineering invariants

For any change to a public path, moniker, query domain, or stream source, use the [namespace review checklist](docs/namespaces/STANDARD.md#review-checklist-for-every-future-change). Check the [runtime manifest](docs/namespaces/MANIFEST.md) for collisions and record any change of meaning. Update the Rust registry and manifest together. The catalog test checks their paths in both directions.

1. Memory safety (`#![forbid(unsafe_code)]`): keep `#![forbid(unsafe_code)]` in every crate outside the isolated Win32 FFI modules in `crates/s2-adapter-windows`. On Linux and FreeBSD, prefer pure Rust over `/proc`, `/sys`, Unix domain sockets, or bounded subprocesses.
2. Zero dependency bloat: do not add third-party crates when stdlib or a small focused helper suffices.
3. Fail honest, never fabricate: never invent metrics, fake PIDs (`0`), or pretend a headless host has audio or displays. Report explicit boundaries (`capability_unavailable` with sibling hints) or omit unsupported capabilities cleanly.
4. Cross-platform compilation: `s2-adapter-linux` and `s2-adapter-freebsd` must compile and unit-test on Windows, Linux, and FreeBSD. Gate OS-specific stdlib calls under `#[cfg(unix)]` with clean non-Unix stubs.
5. 0% idle load: capture, audio taps, event bridges, and encoders must activate on demand and tear down when the last subscriber disconnects.
6. Privacy defaults: sensitive namespaces (`system.display.capture`, `system.display.preview`, `system.console`, `system.audio.devices.recording`, `system.file.read`, `system.clipboard`) default to `TrustRing::Local` (and `stream=off` for clipboard).
7. Zero secrets or hardware PII in git: sanitize hostnames, usernames, home paths, LAN IPs, serial numbers, and tokens in fixtures and docs. Never commit real desktop screenshots or audio recordings.

## Verification gates before opening a PR

Run these checks locally on your OS:

```bash
# 1. Cross-platform workspace tests (--test-threads=1 is required on Windows for AMD AMF safety)
cargo test --workspace -- --test-threads=1

# 2. Strict Clippy across all targets
cargo clippy --workspace --all-targets --no-deps -- -D warnings
```

If you are developing on Windows with cross-compilation toolchains installed, also run the 3-OS release check (`.\scripts\build-release.ps1 -Check`). Linux and FreeBSD contributors do not need to run `build-release.ps1` locally.

## Adapter and quirk-fix checklist

- Keep parsing, normalization, and framing in pure functions covered by sanitized golden-fixture unit tests.
- Record every real-hardware quirk once in `docs/adapters/<os>.md` using the 5-field ledger format and update the summary row in `docs/adapters/README.md`.
- Include the sanitized Setup Compatibility Report in your issue or PR description.
