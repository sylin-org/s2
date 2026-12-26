# First session with S² 0.3.0

Build on a development machine with Rust 1.92 or newer. Use the MSVC toolchain on Windows. The [workspace](../Cargo.toml) uses crates.io and local workspace members.

```sh
git clone https://github.com/sylin-org/s2.git
cd s2
cargo build --release --locked -p s2-cli
```

Run `./target/release/s2` on Unix or `.\target\release\s2.exe` in PowerShell. Below, `s2` means that binary on your PATH. For a static Linux or FreeBSD cross-build, see [release builds](../CONTINUATION.md#release-builds).

## Check this machine

```sh
s2
s2 help
s2 card
s2 doctor
s2 capability.inventory where has_gap=true --details
```

The first command gives the same host pulse as `s2 this`. A card summarizes resources. Doctor reports findings and incomplete observations. If an expected device is missing, look for a capability gap before treating the device as absent.

## Ask a narrower question

```sh
s2 describe service.inventory
s2 service.inventory where status=up orderby working_set_mb desc take 5 select id,working_set_mb
s2 service.inventory where status=up count --json
s2 describe playback.volume
```

Use `where` to choose rows, `orderby` to rank them and `select` to choose fields. `service` alone describes the overall state. The last command shows how a short name maps to `system.audio.playback.volume`. See [addresses and selectors](namespaces/USAGE.md).

## Inspect a service safely

Choose an ID from the inventory. On Windows a print service may appear as `Spooler`. Quote bracketed arguments if your shell expands patterns.

```sh
s2 "service[Spooler]"
s2 explain Spooler
s2 run "service[Spooler].restart" --dry-run
```

Review dependent services and possible interruptions. Leave `--dry-run` in place during inspection.

## Watch a bounded stream

```sh
s2 watch service.inventory take 3 within 10s
s2 watch metric.inventory take 5 within 15s
```

`take` caps emitted events. `within` ends the watch even on a quiet host. Stop a longer subscription with Ctrl+C.

## Try a second interface

```sh
s2 launch --read-only --no-mdns --no-koi
```

In another terminal, request the same inventory over HTTP. The loopback port defaults to 7722.

```sh
curl -G http://127.0.0.1:7722/api/v1/s2 --data-urlencode "c=service.inventory take 5"
```

For an assistant, configure the executable as `s2` with arguments `["mcp","--read-only"]`. The stdio process needs no HTTP server. Read the [MCP examples](HOWTO.md#assistant-tools) and [privacy defaults](../SECURITY.md) before allowing external clients.

## Check your fleet

```sh
s2 peer.inventory
s2 fleet/all doctor
```

An empty discovery result is possible on an isolated host. Check [discovery and verified routes](HOWTO.md#koi-companion-settings) if an expected peer is missing.
