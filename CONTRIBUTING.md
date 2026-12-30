# Contributing to S²

Start with a small reproducible question. Include the command, expected observation, actual evidence and a synthetic fixture. Use the [adapter playbook](docs/adapters/ADAPTER_PLAYBOOK.md) for platform gaps and [private reporting](SECURITY.md#reporting-security-issues) for security issues.

## Build a standalone checkout

Use Rust 1.92 or newer, Edition 2024, Cargo and Clippy. Windows uses MSVC. Linux and FreeBSD builds can run natively or through the [local release script](CONTINUATION.md#release-builds).

```sh
git clone https://github.com/sylin-org/s2.git
cd s2
cargo build --locked -p s2-node
```

### Local LinqR development

The [workspace](Cargo.toml) consumes LinqR 0.4.0 and koi-wire 2.3.1 from crates.io. A normal build needs no sibling checkout. Reproduce a suspected upstream issue in isolation with the locked version. Keep local experiments and path overrides out of submissions. Review lockfile changes for accidental source or feature changes.

## Choose the owner

- Follow the [module map](CONTINUATION.md#where-to-change-query-behavior). Add a resource to the owning [context](crates/s2-spec/src/context/) and its engine handler. Preserve the [grammar](docs/namespaces/STANDARD.md) and update the [manifest](docs/namespaces/MANIFEST.md).
- Implement a native probe in the corresponding adapter module. Compose focused traits through `SystemAdapter`. Keep the shared DSP, image and muxing code in [s2-media](crates/s2-media/src/).
- Keep unsafe code inside the reviewed Win32 FFI boundary. Prefer existing Rust facilities. The default CLI and engine stay free of SQLite and native TLS dependencies. Keep `linqr/verify` in development builds.
- Run external commands with argument arrays, deadlines and bounded output. Do not invent a value for missing data. For a new watch, test cancellation, overflow, rebaseline and shutdown.
- Check each source before acquisition. Exercise both allowed and denied rings through the [public interfaces](docs/CODEC.md). Keep secrets and row payloads out of traces, fixtures and issue reports.

## Verification

Run the following from the repository root. Use the default parallel test runner. Live Windows audio and encoder tests coordinate access to shared devices.

```powershell
Remove-Item Env:RUST_TEST_THREADS -ErrorAction SilentlyContinue
cargo test -p s2-engine --test architecture_boundaries --locked
cargo test --workspace --locked
cargo test -p s2-node --features history --locked
cargo test -p s2-engine --no-default-features --locked
cargo test -p s2-engine --features history --locked history
cargo test -p s2-engine --test verify_rules --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy -p s2-engine --no-default-features --all-targets --locked -- -D warnings
cargo clippy -p s2-node --target x86_64-unknown-linux-musl --locked -- -D warnings
cargo clippy -p s2-node --target x86_64-unknown-freebsd --locked -- -D warnings
.\scripts\build-release.ps1 -Check
```

Use `rustup target add x86_64-unknown-linux-musl x86_64-unknown-freebsd` if the cross-target standard libraries are missing. Verify [CI](.github/workflows/ci.yml) and [release](.github/workflows/release.yml) expectations before proposing packaging changes.

## Submit evidence

State the user-visible behavior and the affected context. Include test counts, any ignored tests, native systems exercised and cross-build results separately. Document adapter quirks in the [OS lessons](docs/adapters/README.md) with their regression tests. Remove identifiers, private paths, tokens, screenshots and audio before sharing a report.
