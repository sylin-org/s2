# S² · Semantic Substrate

S² is a single executable for inspecting and operating Windows, Linux and FreeBSD machines. Run it once for a host summary, keep a query open to watch changes, or ask the same question across a fleet. The CLI, Web Console and MCP tools use the same [resource catalog](docs/namespaces/MANIFEST.md).

**[Prelude](VISION.md#prelude)** · Rust 1.92+ · MIT or Apache-2.0

[Tested operating systems, desktops and compositors](docs/COMPATIBILITY.md) · [Installation and persistence](docs/COMPATIBILITY.md#installation-and-persistence)

## Quick start

For a machine service on SteamOS, follow the [immutable Linux installation guide](docs/adapters/steamos.md). The standard Linux executable handles persistent storage and systemd registration.

Download a [native release](https://github.com/sylin-org/s2/releases) or use the
[registry installation instructions](packaging/README.md#first-publication-and-installation)
for `@sylin-org/s2` on npm and `s2-node` on crates.io. Both install the `s2` command.
For Cargo releases through 0.6.3, use the original package name `sylin-s2`.

Build from the repository root. Cargo fetches LinqR 0.4.0 and koi-wire 2.3.1 from crates.io. The [locked dependencies](Cargo.lock) are sufficient for a standalone checkout.

```sh
cargo build --release --locked -p s2-node
```

Run `target/release/s2` (`target\release\s2.exe` on Windows). The examples assume that executable is on your PATH.

```sh
s2
s2 doctor
s2 explain Spooler
s2 service.inventory where status=up take 5 select id,status
s2 watch service.inventory take 3 within 10s
```

Bare `s2` shows a snapshot of this host. `doctor` reports findings and coverage gaps. `explain` follows evidence for a target through sockets, processes and services, plus Koi routing when available. Substitute a service on your machine for `Spooler`. See the [quickstart](docs/QUICKSTART.md) for a first session.

## Find the right resource

| Question | Command |
| --- | --- |
| How many services are running? | `s2 service.inventory where status=up count` |
| Which process uses the most RAM? | `s2 process.inventory orderby working_set_mb desc take 1` |
| Which physical devices are bottlenecked? | `s2 device.inventory where bus.bottlenecked` |
| What storage is available? | `s2 storage.volume.inventory` |
| Can I change the output level? | `s2 describe playback.volume` |
| What did the adapter actually observe? | `s2 capability.inventory where has_gap=true details` |
| Which peers are visible? | `s2 peer.inventory` |
| Which hosts need attention? | `s2 fleet/all doctor` |

`service` is a summary. `service.inventory` lists rows. `service[Spooler]` addresses one row. Use `s2 describe` to explore the tree and `s2 ask "gpu vram"` to search by intent. A short name such as `battery.inventory` resolves to `system.power.battery.inventory`. Structured requests carry the full address.

[Resource guide](docs/namespaces/USAGE.md) · [Addressing rules](docs/namespaces/STANDARD.md) · [Query and watch recipes](docs/HOWTO.md)

## Lower playback while you speak

```sh
s2 watch playback.samples duck by recording.samples where rms_db gt -28 sustained 80ms floor -14db within 30s as wav --out playback.wav
```

The microphone controls the volume. Only playback goes into the WAV. To include your voice, use `playback.samples + recording.samples mix` instead. Both commands need permission to stream both sources. See [mixing, motion replay and session gates](docs/HOWTO.md#mix-and-duck-audio) for more examples.

## Preview a change

```sh
s2 service/Spooler plan restart
s2 service.inventory where status=down plan start
s2 suggestions where installable=true plan install
s2 updates plan install
s2 plan set hostname lab-node
s2 setup plan
```

Review the affected resources, privileges and proposed operation before applying anything. A preview cannot establish that a live operation will succeed. The adapter runs under the OS permissions of the invoking account or service.

## CLI, HTTP and MCP interfaces

- Append `--json` for scripts. Watch streams can emit newline-delimited JSON.
- `s2 launch --read-only` opens the embedded Web Console. `s2 serve --read-only` serves it at `http://127.0.0.1:7722` without opening a browser. Keep the loopback bind unless you have reviewed [network and privacy boundaries](SECURITY.md).
- Use `s2 mcp --read-only` over stdio or `POST /mcp` over HTTP. Call `s2_discover` with `{"mode":"describe","resource":"system.process.inventory"}` first. Use the returned fields in `s2_exec`.
- `GET /api/v1/s2?c=doctor` runs a read. `POST /api/v1/s2` accepts a command or one v2 resource query. See the [wire reference](docs/CODEC.md).

```json
{"resource":"system.service.inventory","wire_query":{"select":["id","status"],"take":5}}
```

## Koi mesh integration

S² works independently. With [Koi](https://github.com/sylin-org/koi) 2.2, use `KOI_URL` for a custom local API address, `KOI_TOKEN_FILE` for credentials and `KOI_DISABLED=1` to disable integration. Only authenticated member transport confers Mesh identity. A failed verified connection never retries through ordinary HTTP.

```sh
s2 peer.inventory where trust=verified
s2 fleet/all power.readiness
s2 fleet/all suitable inference vram=12GiB ram=16GiB
```

Check the per-host outcomes before treating a fleet total as complete. See [fleet queries](docs/HOWTO.md#fleet-queries) and [Koi settings](docs/HOWTO.md#koi-companion-settings).

## Run unattended

`s2 install --user --read-only` previews startup configuration. `s2 uninstall --user` previews removal. Both require `--apply` to change startup state. Inspect the service with `s2 logs --tail 30`. [Recording history](docs/HOWTO.md#embedding-options-and-history) requires both a history-enabled build and an explicit recording path.

## Workspace architecture

| Crate | Responsibility |
| --- | --- |
| [s2-spec](crates/s2-spec/src/) | Ten bounded contexts, typed records, policy, shapes and Catalog |
| [s2-engine](crates/s2-engine/src/) | Command parsing, authorization, query execution, watches, diagnostics and shared MCP |
| [s2-media](crates/s2-media/src/) | Optional capture, FFT, audio, image encoding and fMP4 pipelines |
| [s2-fleet](crates/s2-fleet/src/) | Discovery, trust, fan-out, relay and Koi member calls |
| [s2-web](crates/s2-web/src/) | HTTP, streaming and embedded console |
| [s2-node](crates/s2-node/src/) | Executable, stdio transport, rendering and unattended operation |
| [Windows](crates/s2-adapter-windows/src/) | SCM, SetupAPI, DXGI, WASAPI and other Win32 providers |
| [Linux](crates/s2-adapter-linux/src/) | Kernel filesystems, init systems and desktop providers |
| [FreeBSD](crates/s2-adapter-freebsd/src/) | sysctl, ZFS, rc.d, sockstat and OSS |

The engine enables `media` and `fleet` by default. `--no-default-features` omits media. SQLite is opt-in through `history`. The [boundary suite](crates/s2-engine/tests/architecture_boundaries.rs) checks dependency trees, grammar, privacy and fixture dispatch.

## Development and research

Start with the [contributing guide](CONTRIBUTING.md), [module map](CONTINUATION.md), [adapter lessons](docs/adapters/README.md) and [adapter playbook](docs/adapters/ADAPTER_PLAYBOOK.md). The [CI workflow](.github/workflows/ci.yml) and [release workflow](.github/workflows/release.yml) describe automated checks and packaging.

Earlier experiments measured [agent discovery](bench/RESULTS.md) and [remediation](bench/REMEDIATION_RESULTS.md). Those reports describe their respective builds. Use the current manifest for executable examples.
