# Using the resource catalog

## From a question to a row

Start with discovery. The following commands work without starting the web server.

```sh
s2 ask "service memory"
s2 describe service.inventory
s2 service
s2 service.inventory where status=up orderby working_set_mb desc take 5
```

The summary and list answer different questions. Choose an ID from the list and inspect one service. Substitute a real service ID for `Spooler`.

```sh
s2 "service[Spooler]"
s2 "service[Spooler].dependencies"
s2 service/Spooler plan stop
s2 service.inventory where id=Spooler plan restart
```

The dependencies table describes what the service requires. The stop preview reports affected dependents where the OS can identify them. Review the [adapter notes](../adapters/README.md) when those sets differ between systems.

## Inspecting the evidence

```sh
s2 describe battery.inventory
s2 battery.present
s2 battery.inventory details
s2 thermal.readings
s2 condition.inventory where state=unknown select id,evidence
s2 power.readiness
```

A report can distinguish hardware absence from a missing provider, insufficient privileges, a stale measurement or an unsupported field. Keep that distinction in automation. A missing temperature is no evidence of safe thermal headroom.

## Understanding capability gaps

```sh
s2 capability.inventory where has_gap=true select namespace,gap,explanation,remediation details
s2 package.suggestion.inventory
s2 suggestions where installable=true plan install
s2 setup plan
```

Read the explanation before installing anything. A desktop provider might require an interactive session. An installer cannot create missing hardware or grant a remote caller access.

## Watching capability transitions

```sh
s2 watch capability.transitions take 3 within 30s
s2 watch playback.inventory take 3 within 30s
```

A change to an inventory is distinct from a media sample. For PCM output request `playback.samples` explicitly. Recording and display capture have separate permissions. [Watch recipes](../HOWTO.md#watch-a-typed-inventory) explain event limits and time windows.

## Active media pipelines

```sh
s2 describe media.pipeline.inventory
s2 media.pipeline.inventory where subscriber_count gt 0 select id,sink_format,node_count,dropped_frames,duck_gain_db,subscriber_count
s2 watch media.pipeline.inventory take 3 within 30s
```

Each row describes one active worker in the current engine. A fresh CLI process normally has no rows. To see a recording made over HTTP, [query that server](../HOWTO.md#inspect-a-running-stream). The worker ID stays the same while subscribers share it. `node_count` includes sources, passes and the sink. `dropped_frames` counts skipped input blocks and output deliveries reported by consumers. A closed gate or an idle motion trigger contributes no drops. `duck_gain_db` is the current attenuation in dB and is null for a graph without ducking.

The inventory defaults to Local. A caller with inventory access sees only pipelines whose inputs it can use, including [microphone and session controls](../HOWTO.md#mix-and-duck-audio). An engine built without `media` reports the capability as unavailable and returns an empty inventory.

## Querying peers

```sh
s2 peer.inventory select id,trust
s2 fleet/all battery.inventory
s2 fleet/all condition.inventory where severity=critical
```

Inspect the per-host outcome first. An unreachable host, a policy refusal and an empty successful query mean different things. For a single machine, use its ID in place of `all`.

## Using a canonical address

`s2 describe playback.volume` prints `playback.volume (canonical: system.audio.playback.volume)`. For a structured [HTTP query](../CODEC.md), send the complete address.

```json
{"resource":"system.audio.playback.inventory","wire_query":{"select":["id"],"take":5}}
```

[Addressing standard](STANDARD.md) · [All paths and defaults](MANIFEST.md) · [Development guide](../../CONTINUATION.md)
