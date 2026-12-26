# Adapter playbook

Use this workflow to audit a machine, fix a platform discrepancy or add support for a new desktop, distribution or OS. Read the [resource standard](../namespaces/STANDARD.md) and the relevant [OS lessons](README.md) first.

## Quick start for users

For an audit, ask the agent to run the read-only checks below, compare the results with native evidence and report the first reproducible discrepancy. Specify whether it may read sensor, package, service or device details. Do not send a raw host snapshot to a public issue.

For an implementation, include an anonymized input fixture, the expected observation, the platform boundary and a command that demonstrates the result. Request a regression test and updates to the owning adapter's lessons.

## Phase 1 · Read-only host audit

Record the OS, architecture, init or service manager, compositor and privilege level. Identify the installed binary and any active service before testing. For a remote target, build locally and transfer the matching artifact. A 64-bit Linux binary cannot run on a 32-bit OS.

```sh
s2
s2 doctor
s2 capability.inventory where has_gap=true --details
s2 setup --check
s2 cpu
s2 gpu.inventory
s2 memory.inventory
s2 storage.volume.inventory
s2 device.inventory
s2 service.inventory take 5
s2 process.inventory take 5
s2 socket.inventory take 5
s2 metric.inventory
s2 package.inventory take 5
s2 battery.inventory
s2 thermal.readings
s2 power.coverage
```

For desktop work, inspect metadata first. Screen contents, clipboard data, audio and console cells can contain sensitive information. Capture only with permission and in a controlled session.

```sh
s2 display.inventory
s2 playback.inventory
s2 recording.inventory
s2 console.inventory
s2 describe clipboard.content
s2 describe hostname
s2 watch metric.inventory every 1s take 2 within 5s
```

Cross-check with a native observation from the same privilege level and time interval. Avoid changing packages, restarting services or granting access during an audit. A missing GUI on a headless machine is an expected boundary.

## Phase 2 · Classify each finding

| Evidence | Next step |
| --- | --- |
| Native tools and S² agree | Record the tested configuration and stop. |
| Hardware or session is absent | Confirm the capability explains the absence. |
| Native access is denied | Preserve the restricted view. Check identity, ownership and session evidence. |
| Helper missing | Check `package.suggestion.inventory` and setup advice. Do not install automatically. |
| Adapter misreads available data | Reduce it to synthetic input, expected output and a failing test. |
| All adapters lack the concept | Define the contract in [s2-spec](../../crates/s2-spec/src/context/) before extending a provider. |

## Phase 3 · Sub-adapter wiring map

Each of the ten [adapter traits](../../crates/s2-engine/src/adapter/platform/) owns a bounded context. The blanket [SystemAdapter](../../crates/s2-engine/src/adapter/platform.rs) composes them. Look in the source tree for [Windows](../../crates/s2-adapter-windows/src/), [Linux](../../crates/s2-adapter-linux/src/) or [FreeBSD](../../crates/s2-adapter-freebsd/src/).

| Context | Start with |
| --- | --- |
| Host | `identity.rs`, `host.rs`, hostname handling and setup |
| Compute | CPU evidence in `host.rs`, RAM and VRAM in `memory.rs` |
| Storage | `storage.rs`, filesystem and device identity |
| Device | `devices.rs`, topology and exported resources |
| Runtime | `processes.rs`, `services.rs`, `session.rs`, `substrate.rs` |
| Network | `sockets.rs` and [fleet discovery](../../crates/s2-fleet/src/discovery.rs) |
| Power | `power.rs`, `battery.rs`, `thermal.rs` |
| Packages | `packages.rs`, manager backends, update and suggestion providers |
| Desktop | `audio.rs`, `display.rs`, `console.rs`, `appearance.rs`, `clipboard.rs` and `clock.rs` |
| Meta | `metrics.rs`, capability evidence, diagnostics and platform event sources |

Keep native media sessions behind [MediaAdapter](../../crates/s2-media/src/adapter.rs). Reuse [s2-media](../../crates/s2-media/src/) for shared transforms and encoding. The default stack must not add native TLS or SQLite dependencies.

### Add a Linux compositor

1. Implement the focused backend in [desktop](../../crates/s2-adapter-linux/src/desktop/). Separate parsing from live reads.
2. Register provider priority and fallback in [desktop/mod.rs](../../crates/s2-adapter-linux/src/desktop/mod.rs). Keep passive session detection in [probe.rs](../../crates/s2-adapter-linux/src/probe.rs).
3. Exercise a missing session, a denied session, mixed desktop evidence and an available provider. Check that discovery does not start capture. Keep Unix-only calls gated for Windows fixture tests.

### Add an OS adapter

Start from the [workspace](../../Cargo.toml). Implement the focused traits, add a target-gated [CLI dependency](../../crates/s2-cli/Cargo.toml), wire native selection and add portable fixtures. Keep unavailable operations explicit. Check the OS release target before promising support.

## Phase 4 · Regression tests and privacy

- Reproduce the defect in a pure parser test. Include empty, truncated, malformed and permission-denied input. Bound subprocess time, captured bytes, queues and cancellation.
- Check the [fixture](../../crates/s2-engine/src/adapter/fixture.rs), public query and a denied caller. Verify the same identity in a projected watch. Stop native acquisition after the last subscriber disconnects.
- Keep private values out of logs, assertions and screenshots. Use synthetic rows for media, clipboard, host IDs and account data.
- Run the native adapter suite and the [full verification matrix](../../CONTRIBUTING.md#verification). Distinguish live tests from cross-compilation.

## Phase 5 · Record the lesson

Add a short entry to [Windows](windows.md), [Linux](linux.md) or [FreeBSD](freebsd.md). Link the provider and regression test. Update the [manifest](../namespaces/MANIFEST.md) only if the shared contract changed.

## Setup compatibility report

Include OS and architecture, service manager, session type, caller permissions, canonical resource, expected and actual evidence, classification, provider decision and test counts. Mark untested hardware and skipped probes explicitly. Report sensitive failures through [private reporting](../../SECURITY.md#reporting-security-issues).
