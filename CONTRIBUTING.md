# Contributing to S²

Contributions are welcome, especially OS/distro audits, sub-adapters for Linux compositors or init systems, FreeBSD desktop support, and macOS porting work. See [docs/adapters/README.md](docs/adapters/README.md) for current platform coverage and open contribution gaps, and [docs/adapters/ADAPTER_PLAYBOOK.md](docs/adapters/ADAPTER_PLAYBOOK.md) for the step-by-step audit and adapter guide (including copy-paste prompts for coding agents).

## Prerequisites and workspace setup

Install Rust 1.91 or newer with Cargo and Clippy. From a clean checkout, the
first build downloads LinqR from Git. The [manifest](Cargo.toml) pins all seven
direct dependencies to `147a5e4` and [Cargo.lock](Cargo.lock) records the full commit.

```sh
git clone https://github.com/sylin-org/s2.git
cd s2
cargo build --locked
```

Use `cargo build --release -p s2-cli` for a native release binary. On Linux,
install the static target with `rustup target add x86_64-unknown-linux-musl`.
On FreeBSD, use `pkg install rust` or rustup. On Windows, use the MSVC toolchain.

### Local LinqR development

Skip this step for S²-only changes. To test edits in a sibling `../LinqR`
checkout, copy the [patch template](.cargo/config.toml.example) into place
from the S² root. If you have a local Cargo config, merge its settings first.

```sh
cp -i .cargo/config.toml.example .cargo/config.toml
cargo build
cargo tree -p s2-engine -i linqr
```

In PowerShell, use `Copy-Item .cargo/config.toml.example .cargo/config.toml -Confirm`.
Check that the tree shows your local path. The override is ignored by Git,
but Cargo can rewrite the tracked lockfile. Before submitting, disable the
patch, review `git diff -- Cargo.lock` and revert only local source changes.
Run `cargo build --locked` again and confirm the tree shows the pinned Git revision.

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

The [CI workflow](.github/workflows/ci.yml) runs these checks on branch pushes
and pull requests. Keep the workspace suite serial to avoid concurrent Windows
media driver calls.

```sh
cargo test --locked --workspace -- --test-threads=1
cargo test --locked -p s2-engine --no-default-features -- --test-threads=1
cargo test --locked -p s2-engine --features history history -- --test-threads=1
cargo test --locked -p s2-engine --test verify_rules
cargo clippy --locked --workspace --all-targets --no-deps -- -D warnings
```

CI also runs strict Clippy for Linux musl and FreeBSD. On Windows, run
`.\scripts\build-release.ps1 -Check` to check and build all three targets.
The [release workflow](.github/workflows/release.yml) uses that script on
`v*` tag pushes. It checks for lockfile drift before publishing the three
x86_64 binaries and their SHA-256 checksums.

For changes to [MCP](crates/s2-engine/src/mcp.rs), test discovery and execution
over both transports with the same caller ring. For [inventory watches](crates/s2-engine/src/watch/inventory.rs),
verify that two subscribers share one poll and retain separate permits.

## Adapter and quirk-fix checklist

- Keep parsing, normalization, and framing in pure functions covered by sanitized golden-fixture unit tests.
- Record every real-hardware quirk once in `docs/adapters/<os>.md` using the 5-field ledger format and update the summary row in `docs/adapters/README.md`.
- Include the sanitized Setup Compatibility Report in your issue or PR description.
