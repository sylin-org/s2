# Querying S² resources

[Full manifest](MANIFEST.md) · [Naming standard](STANDARD.md) · [Original review](README.md)

Use a resource for a host summary, a dot for a property, `.inventory` for a list and a slash for one observed ID. A moniker expands once. For example, `playback.volume`, `audio.playback.volume` and `system.audio.playback.volume` all address the default output volume.

```sh
s2 capability.inventory count
s2 capability.inventory select namespace,kind,access,exposure
s2 describe playback.default
s2 playback
s2 playback.inventory where connected select id,name
s2 recording.default
s2 watch playback.spectrum take 3
s2 battery.present --details
s2 battery.inventory select id,state,charge,health
s2 power select source,external.online,battery.present,battery.charge
s2 'condition[thermal.pressure].severity'
```

For example, if `dac-0` and `pack-0` appear in those inventories, use `s2 playback/dac-0.volume` and `s2 battery/pack-0.charge`. Keep opaque IDs case sensitive. Quote dotted keys as in `s2 'service[demo.service].dependencies'`. A missing explicit key fails. S² never intentionally substitutes another device for a keyed read.

## Interpreting data

- **Playback and recording** each follow the OS default for that role. If the provider cannot establish a single default, the default reference, volume and mute summary are null. A connected endpoint alone does not establish active playback. Volume is a ratio from 0 to 1. `s2 set playback.default dac-0 --dry-run` validates the ID in the playback inventory.
- **Battery support, presence and telemetry** are separate questions. Hardware evidence can establish support with unknown presence. An explicitly empty bay can establish absence. Missing data leaves values null. Pack inventory can be unavailable even with a useful OS aggregate. Check `battery` for completeness before treating a list as exhaustive.
- **Battery units** are percent for charge and health, Wh for stored energy and capacities, seconds for runtime and time to full, °C for temperature and V for voltage. Draw is positive during discharge and negative during charge. Pack percentages are never averaged. The multi-pack calculation uses summed energy and full capacity in compatible units. Voltage and cycles at the root require a single confirmed pack.
- **Sensitive reads** use explicit children such as `clipboard.content`, `console.screen` and `display.capture`. Audio spectra and raw samples are separate. For example, `watch playback.samples as wav` is a media request. Existing provider grants remain upper limits. A joined peer still needs the appropriate policy.

## Inspecting the evidence

```sh
s2 capability.inventory select namespace,status,basis,confidence,evidence_source,observed_at_ms --details
s2 battery.supported --details
s2 battery.present --details
s2 fleet/all battery select supported,support_basis,support_confidence,present,charge
s2 thermal.readings --details
s2 gpu.acceleration --details
```

Use `status` for availability to the caller. Use `basis` to distinguish a declaration from a successful observation. The detailed catalog checks battery, audio endpoints, displays and thermal sensors where permitted. Query drive health and acceleration directly for their own evidence. A driver can advertise an acceleration profile without ever encoding a frame.

Detailed scalar reads place the answer in `value.entries.value` and the evidence alongside it. Detailed row responses carry a separate `evidence` object when available. A daemon can remember the last conclusive signal per eligible static path for its lifetime. A fresh CLI process starts with no such history. `last_known` is historical even when the current answer is null.

| Battery support basis | What the adapter established |
| --- | --- |
| `pack_observed` | A system battery is present. |
| `driver_bound` | Linux attached a battery driver. The slot can be empty. |
| `os_reported` | The OS exposes battery support independently of live pack readings. |
| `firmware_only` | Firmware describes a possible battery. Support remains unknown. |
| `unsupported` | The provider explicitly reports no support. |
| `unknown` | No usable support evidence. |

## Understanding capability gaps

Start with a single host and use LinqR to narrow the result. The short form checks the provider, setup and caller. Adding `--details` samples the permitted sources and resolves applicable package features. For a peer, the target evaluates its own evidence and the requesting caller’s permissions.

```sh
s2 capability.inventory where has_gap=true select namespace,gap,explanation,remediation --details
s2 fleet/all capability.inventory where gap=driver_unbound select namespace,explanation --details
s2 battery.present --details
s2 storage.drive.health --details
s2 gpu.acceleration --details
s2 package.suggestion.inventory select id,reason,manager,name,installable
```

| Field | Interpretation |
| --- | --- |
| `has_gap` | An evidence limit, unmet prerequisite or access boundary was identified. False also covers untested resources. |
| `gap` | A machine-readable reason such as `policy`, `provider`, `session`, `setup`, `driver_unbound` or `presence_unknown`. |
| `explanation` | What the provider established and why the answer is limited. |
| `remediation` | Optional guidance. Null when there is no appropriate next step. |
| `suggestion_ids` | Comma-separated feature IDs from the target’s current suggestion catalog. Improvements can be useful even on a working resource. |

On an individual detailed answer, inspect `evidence.gap` for the code, explanation and optional remediation. Its location follows the surrounding evidence envelope. Some unavailable providers return a structured error before there is any answer to annotate. A known negative such as an absent battery can be conclusive. Unresolved occupancy and missing enumeration may appear on separate rows for the same underlying limitation. Count resources separately from underlying causes.

In the web console open **Cards → Capabilities**. The default filter separates evidence and setup gaps from missing providers and policy restrictions. **Other** includes declared and working resources. **Check drive & GPU data** runs additional read-only diagnostics on demand. Use **Suggested packages** to review target-specific options. A preview and explicit installation remain separate actions. **All LAN → Check capability gaps** compares callers across hosts and keeps skipped and failed targets visible. Refresh to pick up changed sessions and hardware.

## Watching capability transitions

`system.capability.transitions` is a typed, on-demand stream. Its moniker is `capability.transitions`. Each subscription establishes its own baseline. Leave the stream open during the change you want to observe.

```sh
s2 watch capability.transitions
s2 watch capability.transitions where event=gap_closed select ts_ms,namespace,previous_gap,current within 2m
s2 watch capability.transitions where namespace=system.power.battery.present select previous,current,gap take 1 within 60s
s2 watch capability.transitions --changes-only every 5s within 30s as ndjson
s2 describe capability.transitions
```

Open **Cards → Capabilities → Watch changes** for this machine or a verified peer through the local member relay. The panel retains the latest 50 changes and stops when you switch cards or views. **Refresh checks** refreshes the separate assessment. SSE clients can request `GET /api/v1/s2?c=watch%20capability.transitions`. NDJSON, CBOR sequences and Protobuf use the existing watch encodings.

The default initial `snapshot` has `row.event=ready` and counts of authorized resources, gaps and conditions. Counts reflect the caller and may be smaller than the manifest. Use `--changes-only` to suppress it. Subsequent `changed` envelopes contain an edge keyed by the canonical namespace or bracketed condition ID. Filters and projections apply to the resulting rows. A matching baseline counts toward `take`. A quiet stream can finish at `within` without a single change.

| Event | Meaning |
| --- | --- |
| `gap_opened`, `gap_closed`, `gap_changed` | Compare `previous_gap` and `gap`. A closed gap means the previous limitation cleared. A negative observation such as a confirmed empty slot can also close a gap. |
| `state_changed` | Compare `previous` and `current`, or the severity fields. These include interpreted conditions, workload readiness, power source, charging state and lock state. Device inventory compares aggregate binding counts. |
| `availability_changed` | Compare the hardware, session and setup fields. |
| `evidence_changed` | Confidence or evidence source changed. |
| `suggestions_changed` | Compare optional feature IDs. No install or configuration runs. |

Each resource emits at most one row per observation, with the highest priority event in table order. `changed_fields` lists all changed dimensions. Raw charge, temperatures, changing timestamps and evidence prose alone do not trigger events. Multiple resources can reflect one physical change. A missing observation stays distinct from a negative observation. Use `capability.inventory --details` for current evidence and `condition.inventory` for current conditions.

The stream samples the same passive inventory as a detailed check, plus aggregate device bindings, session lock state, readiness and conditions. Other resources track their declarations, session, hardware and setup evidence. It does not subscribe to media, scan drives or exercise actions. The default wait between observations is 10 seconds with a 2-second minimum. Probe time adds to this interval. Short-lived states between observations and device swaps that preserve aggregate counts can be missed. Use `watch events` for individual OS events.

Concurrent subscriptions under the same caller ring, read-only posture and policy generation can share an observation for up to one second. A policy change terminates the stream. Reconnect to start a fresh baseline. There is no persistent transition journal or replay across disconnects. Dropping the last subscription stops sampling after any in-flight probe finishes.


## Querying peers and applications

```sh
s2 fleet/all battery where supported=true and present=false
s2 fleet/all battery.inventory select id,charge,health
s2 fleet/all global metric.inventory orderby id take 10 select id
s2 fleet/all condition.inventory where severity=warning
```

Without `global`, filters, limits and terminals apply on each peer. Global queries preserve host identity and partial failures. Inspect queried hosts, failures and skips before drawing a fleet conclusion. Missing evidence must not be counted as a negative observation.

HTTP at `POST /api/v1/s2` accepts either a command or a typed resource query. Examples of separate JSON requests follow.

```json
{"cmd":"battery.present --details"}
```

```json
{"version":2,"domain":"system.audio.playback.inventory","wire_query":{"select":["id","name"],"take":5}}
```

```json
{"version":2,"domain":"system.power.battery.inventory","point_key":"pack-0"}
```

Version 2 selects registered resources. Version 1 remains the existing domain protocol. A typed summary query returns rows, while a plain command can return a full snapshot with inventory. MCP accepts `s2_discover` with `{"mode":"describe","domain":"playback.default"}` and `s2_exec` with the command or domain and query fields. Prefer fully qualified paths for structured clients where short names overlap an existing domain. Use CLI or HTTP streaming for subscriptions.

## Boundaries

The catalog registers 164 contracts across platforms. A registration does not imply working hardware or a granted permission. For example, virtual display status can report unavailable on a host without that provider. Support for individual fields depends on the adapter. Streams retain their underlying frame schemas. Some summaries expose only a count in LinqR. Use the inventory to filter or sort individual records. Use `describe` to inspect the available fields.

Use `capability.inventory` for the normalized set. The existing `capabilities` and codec discovery surfaces also include provider identities. Existing domain commands with positional arguments and existing persisted policy names still have consumers. No policy file rewrite or fleet upgrade is implied by building this revision. Older peers can reject a version 2 request. Inspect the per-peer outcome and upgrade the peer before relying on its results.

## Maintaining the contract

Change [the registry](../../crates/s2-spec/src/manifest.rs), [the manifest](MANIFEST.md), the provider or [resource execution](../../crates/s2-engine/src/resources.rs) and any new LinqR projection together. Check the [review checklist](STANDARD.md#review-checklist-for-every-future-change). The catalog tests compare the address set, parse each template, describe all entries and execute unkeyed fixture reads. Extend examples and tests for new key types, permissions, aggregation and failure modes.

