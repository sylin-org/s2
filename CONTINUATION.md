# Maintaining S²

Start with [the resource standard](docs/namespaces/STANDARD.md) and [the manifest](docs/namespaces/MANIFEST.md). Ten context modules own their contracts. Nine Rust crates share the workspace. Cargo uses the locked crates.io releases of LinqR 0.4.0 and koi-wire 2.3.1.

## Where to change query behavior

| Change | Start here | Check alongside it |
| --- | --- | --- |
| Resource, key or access default | [Context declarations](crates/s2-spec/src/context/) | [Catalog](crates/s2-spec/src/catalog.rs), [path parsing](crates/s2-spec/src/path.rs), [policy](crates/s2-spec/src/policy.rs) |
| Grammar or clause | [Parser](crates/s2-engine/src/linq_parser/) | [Codec](crates/s2-engine/src/codec.rs), [wire request](crates/s2-spec/src/fleet_query.rs) |
| Read, write, action or watch | [Resource dispatch](crates/s2-engine/src/context/mod.rs) | The owning [handler](crates/s2-engine/src/context/) and [fixture](crates/s2-engine/src/adapter/fixture.rs) |
| Native observation | [Context traits](crates/s2-engine/src/adapter/platform/) | [SystemAdapter](crates/s2-engine/src/adapter/platform.rs) and [OS lessons](docs/adapters/README.md) |
| Doctor or explain | [Audit](crates/s2-engine/src/adapter/audit.rs) | [Correlation](crates/s2-engine/src/doctor_exec.rs) and [formal proofs](crates/s2-engine/tests/verify_rules.rs) |
| Watch or capture | [Watch coordinator](crates/s2-engine/src/watch/) | [Media adapters](crates/s2-media/src/adapter.rs) and [pipelines](crates/s2-media/src/pipeline/) |
| Peer call | [Fleet execution](crates/s2-engine/src/fleet_exec.rs) | [Trust](crates/s2-fleet/src/trust.rs), [Koi](crates/s2-fleet/src/koi/) and [member transport](crates/s2-fleet/src/member.rs) |
| Interface | [CLI renderer](crates/s2-node/src/render/), [HTTP](crates/s2-web/src/routes/) or [console](crates/s2-web/ui/) | [Shared MCP dispatcher](crates/s2-engine/src/mcp.rs) and [caller classification](crates/s2-web/src/auth.rs) |
| Recorded observations | [History](crates/s2-engine/src/history.rs) | [CLI journal](crates/s2-node/src/journal.rs), retention and live permit parity |

## Invariants to carry through a change

1. Resolve a command through the Catalog once. Keep instance IDs intact. Use canonical addresses in policies and structured queries. Keep grammar suggestions on the error path.
2. Authorize each input before acquiring it. Reapply the caller's permit when reading from a shared sampler or history. Exercise a forbidden predicate and a masked projection. A source with missing evidence must stay distinguishable from a measured zero.
3. Prefer LinqR for queries, grouping, reconciliation and time windows. Keep OS judgment in the adapter or context. Bound queues, subprocess output, peer concurrency and stored observations.
4. Stop samplers, taps and encoders with the final subscription. Avoid shared grants, background capture and idle polling. The optional history recorder and policy watcher require explicit activation.
5. `S2Response` uses the serde tag `kind`. Never flatten a second field with that name. Keep CLI and JSON tests together when changing a response.
6. The web UI ships with the executable. Use DOM text APIs, local assets and the same commands as the CLI. Run `node --check crates/s2-web/ui/app.js` after changes.

## Verification

Follow the [locked matrix](CONTRIBUTING.md#verification). Run Windows tests serially. Parallel native media sessions can destabilize the AMD AMF runtime. The live Koi pipe identity test needs a local SYSTEM Koi service. Record explicitly when it is ignored.

The [architecture tests](crates/s2-engine/tests/architecture_boundaries.rs) walk all context nodes and check the resource manifest. When a node changes, update its declaration, handler, fixture and documentation together. Check both the minimal engine and a history-enabled CLI.

## Release builds

Run from the repository root in PowerShell with rustup and the Windows MSVC toolchain.

```powershell
.\scripts\build-release.ps1 -Check
```

The [build script](scripts/build-release.ps1) uses the Rust linker for the cross-targets and caches the FreeBSD sysroot under `.build/`. The default outputs in `dist/` are `s2-windows-x86_64.exe`, `s2-linux-x86_64-musl`, `s2-linux-i686-musl`, `s2-freebsd-x86_64` and `SHA256SUMS.txt`. To build only for 32-bit Linux, use `.\scripts\build-release.ps1 -Check -Targets linux-i686`. Verify the checksum for the artifact you intend to deploy.

Check the target OS, architecture and existing service manager first. Compile locally or in CI. Transfer only the matching executable. Keep the previous binary available for rollback. A successful cross-build does not establish live hardware coverage.

## Operational notes

- On Windows, member calls depend on the protected Koi pipe. Check the [Windows lessons](docs/adapters/windows.md) before changing broker behavior.
- On Linux, preserve desktop session and compositor evidence. A service can see different devices from an interactive shell. See the [Linux lessons](docs/adapters/linux.md).
- On FreeBSD, allow for cold-cache service discovery. A timeout must surface as incomplete coverage. See the [FreeBSD lessons](docs/adapters/freebsd.md).
- `display.virtual` reports readiness. Never infer that a screen has been created from an available capability.

For a new host or backend, follow the [adapter playbook](docs/adapters/ADAPTER_PLAYBOOK.md). Review [security boundaries](SECURITY.md) before publishing a new source.
