# Namespace review and migration

**Decision** · Use design B. Name resources by function. Put default accessors, explicit instance access and enumeration under the same resource.

**Implementation** · [Usage and current limits](USAGE.md) describes the runtime registry. This review records the previous surface, original design decisions and migration criteria. Fleet rollout is separate.

| Read this | For |
| --- | --- |
| [Namespace standard](STANDARD.md) | Accepted grammar, resource semantics and contributor checklist |
| [Normalized manifest](MANIFEST.md) | Runtime path for each entry, its shape and how it resolves |
| [Current commands](../HOWTO.md) | Commands you can run against the existing implementation |

**Review first** · [Audio](MANIFEST.md#audio) tests whether default-device access is predictable. [Battery](MANIFEST.md#battery) tests whether a summary remains honest with zero, one or several instances. Then review the [breaking choices](#decisions-to-review-before-implementation) and [policy migration](#policy-migration-is-a-release-gate).

The registry contains 164 distinct path entries, including 22 inventories. It includes 25 first-level heads and 11 shortcuts to nested paths. New groupings, projections and selector templates count as entries. They do not imply new hardware providers.

## What changes for a user

| Task | Earlier example | Resource example |
| --- | --- | --- |
| Find the default output ID | `audio.device.playback` | `playback.default` |
| Read its volume | `audio.volume` | `playback.volume` |
| List connected inputs | `audio.devices.recording where connected` | `recording.inventory where connected` |
| Inspect one input | `audio.devices.recording/input-1.muted` | `recording/input-1.muted` |
| Watch a specific monitor | `watch screen.capture/mon-2` | `watch display/mon-2.capture` |
| List packs on each host | `fleet/all power.batteries` | `fleet/all battery.inventory` |
| Identify capable hosts with empty bays | No reliable single query | `fleet/all battery where supported=true and present=false` |
| Query a specific metric | `metrics cpu.total` | `metric[cpu.total]` |
| Plan a service restart | `service demo restart --dry-run` | `run service/demo.restart --dry-run` |
| Find optional packages | `packages.suggestions where installable` | `package.suggestion.inventory where installable` |

The command examples omit the `s2` executable. A status read, inventory query and subscription must be distinguishable without inspecting the requested wire format.

## Audit boundary

The review covers public command and resource names, typed query domains, aliases, selectors, watches, stream inputs, policy identities and transport entry points. Record columns, media options and native adapter parameters stay in their referenced schemas. They do not automatically become individually addressable properties. We did not open capture streams, change a default, exercise privileged actions or deploy the proposal.

| Evidence | Finding |
| --- | --- |
| [Namespace descriptors and parser](../../crates/s2-spec/src/namespace.rs) | 68 literal canonical descriptor paths across platforms. The proposed manifest accounts for all 68 in its current-surface column. |
| Local Windows `capabilities --json` | 66 paths. 8 subtrees, 23 properties, 17 collections, 16 actions and 2 streams. Only `system.console` and `system.console.vts` from the source inventory were absent. Availability varies by provider and session. |
| [Core schema](../../crates/s2-spec/src/schema.rs) | 12 core domains. The accepted parser spellings exceed the aliases shown by discovery. |
| [LinqR codec](../../crates/s2-engine/src/codec.rs) | 29 entity or schema registrations, including nested relations and shared shapes. Directional audio and installed versus pending packages share row schemas while answering different questions. |
| [Engine dispatch](../../crates/s2-engine/src/lib.rs) and [FreeBSD adapter](../../crates/s2-adapter-freebsd/src/namespaces.rs) | Additional handlers include `power.wol.cache`, three power action synonyms and the FreeBSD grouped `clock.ntp` read. These are included in the mapping. |
| [Command parser](../../crates/s2-engine/src/linq_parser.rs), [watch](../../crates/s2-engine/src/watch.rs) and [pipelines](../../crates/s2-engine/src/pipeline.rs) | Topology, stream and file-source parsers maintain their own spellings. A format can influence the interpretation of `watch audio`. |
| [Policy](../../crates/s2-spec/src/policy.rs), [HTTP](../../crates/s2-web/src/lib.rs) and [fleet broker](../../crates/s2-fleet/src/member.rs) | Some public names double as permission keys. Others obtain synthetic policy names or are explicitly allowlisted by the local broker. |

Counts overlap. They describe different views of the same implementation. The proposed rows include new summary projections and explicit properties, so their count is not a measure of new hardware support.

### Highest-priority inconsistencies

1. **Identity and role.** `audio.device` normalizes to the device list, `audio.device.playback` is a writable ID and `audio.devices.playback` is the output list. The proposed family has one explicit default and one inventory. A keyed input cannot become an output through an alias.
2. **Discovery and execution.** The Windows CLI accepted `get power.wol.cache` while `describe power.wol.cache` reported it unregistered. `playback` and `recording` were unknown domains. `audio.playback` and `audio.recording` were unregistered in discovery while media parsing recognizes those spellings. Future discovery must enumerate precisely the public forms that can execute.
3. **Cardinality.** `power.telemetry` and `power.readiness` currently present a single host as a collection. Conversely, managers and wake interfaces hide rows inside a property. Preserve the ability to filter host summaries and make enumeration explicit.
4. **Type.** `power.reboot_required` returns a value and reasons. Both uptime paths return objects. Scalar accessors should have stable types. Additional fields belong to the resource or details.
5. **Point keys.** The generic slash parser splits the first dot into a member. The bracket parser preserves the key internally but serializes to slash form. Some metric, service, capability and condition IDs contain dots. Round-trip typed keys before any global rename.
6. **Default behavior.** The current display summary falls back to the first monitor when no primary is known. The proposal requires evidence for a primary. Battery summaries need completeness rules, while audio accessors need current OS selection.
7. **Aliases with surprising breadth.** `cpu` and `gpu` are accepted for the entire metrics and devices domains today. `ram` and `vram` both name memory. An apparent filter must never be inferred from a spelling.

## Full core and alias ledger

The current spellings below come from `CanonicalDomain::parse`. Each row shows the proposed way to retrieve the same broad data. The migration must inspect the actual query. Several old tokens acquire new meanings. Remove obsolete spellings at a versioned boundary, without silent compatibility rewrites.

| Current accepted tokens | Proposed destination for current data |
| --- | --- |
| `this`, `host`, `system`, `sysinfo` | `host`. Preserve `this` as local scope and bare local rollup. Reserve `system` for the canonical prefix. |
| `card`, `spec` | `card` → `system.host.card` |
| `lan`, `cards`, `fleet`, `peers`, `nodes` with optional `cards` or `card` | `peer.inventory`. Keep routing grammar separate. |
| `doctor`, `anomalies`, `health`, `audit`, `wtf` | `doctor` → `system.host.audit` |
| `capabilities`, `capability`, `caps`, `ns` | `capability.inventory` |
| `memory`, `mem`, `ram`, `vram`, `pools`, `memory_pools` | `memory.inventory`. Select a medium explicitly. |
| `storage`, `disk`, `disks`, `volume`, `volumes`, `fs` | `volume.inventory`. Physical drives and filesystem volumes have different identities. |
| `devices`, `device`, `dev`, `hardware`, `hw`, `pci`, `usb`, `gpu`, `gpus` | `device.inventory`. A GPU-only query is `gpu.inventory`. |
| `services`, `service`, `svc`, `daemon`, `daemons`, `scm` | `service.inventory` |
| `processes`, `process`, `proc`, `procs`, `ps`, `tasks` | `process.inventory` |
| `sockets`, `socket`, `ports`, `port`, `listeners` | `socket.inventory` |
| `metrics`, `metric`, `signals`, `telemetry`, `cpu`, `load` | `metric.inventory`. A CPU summary is `cpu`. |

Preserve explicit point queries through `resource/<id>` or bracketed literal keys. Predicate, projection, order, limit, aggregate, `having`, field type and error semantics must survive translation. Nested `exports`, `dependencies` and `pools` are query relationships. They must not create new global roots.

### Namespace monikers and special cases

The proposed registration rule is one short head for each first-level branch and only the additional nested prefixes identified in the manifest. This table reconciles the old Tier-0 list. Shortcuts in the current release are evidence for migration. They do not automatically become proposed synonyms.

| Current heads or special forms | Proposed treatment |
| --- | --- |
| `audio` | Keep. Replace `audio.device` and `audio.devices` with `audio.inventory` for enumeration. Use the two named role branches for controls. |
| `appearance`, `clock`, `time`, `clipboard`, `clip` | Keep `appearance`, `clock` and `clipboard`. Use explicit `clipboard.content` for payloads. |
| `power`, `conditions`, `diagnostics` | Keep `power` and `diagnostics`. Use `condition.inventory` and `condition[<id>]`. Promote thermal observations. |
| `display`, `displays`, `screen`, `screens` | Use `display`, including `display.inventory` for singular or plural monitor aliases. |
| `console`, `tty` | Use `console` and request `console.screen` explicitly. |
| `network`, `net`, `notify` | `network` groups network functions. A registered parser prefix alone cannot make it readable. Reserve notifications until an actual provider exists. |
| `events`, `event` | Keep `events` for the stream. Keep categories such as `audio.device` and `display.monitor` as event data. |
| `hostname` | Keep the moniker and point it to `system.host.name`. |
| `session`, `sessions`, `substrate` | Use `session` and `substrate`. Enumerate login sessions through `session.inventory`. |
| `packages`, `package`, `pkg`, `update`, `updates` | Use `package` and `update`. Preserve a clear distinction between package actions and whole-host maintenance. |

### Commands, streams and transport boundaries

| Existing surface | Proposed disposition |
| --- | --- |
| `help`, `describe` or `schema`, `ask` | Discovery and intent commands. Generate hints and examples from registered capabilities. Keep schema discovery separate from live status. |
| `get`, bare read, `set`, `run`, `watch`, suffix `describe` and `watch` | Grammar around a resolved resource. Resolve prefix and suffix forms to the same typed request. `--details` changes presentation. `--dry-run` plans and never executes. |
| `this`, `fleet/<target>`, `lan/<target>`, `all`, `global`, `per_host` | Keep local scope and propose `fleet/<target>` as the single documented routing form. `all` is the fan-out target. Migrate `lan/` in scope position only. Preserve trust requirements and result provenance. |
| `also`, `then` | Concurrent and sequential composition. Preserve grouping and evaluate each branch under its own policy. |
| `suitable` or `recommend` | Workload decision command. Keep inference, encoding and build, requested resources, duration, freshness, split and trust controls. Keep candidate decisions and exclusions. |
| `explain`, `snapshot`, `diff` | Causal trace, baseline creation and comparison. Preserve local file constraints and version snapshot contents independently of command names. |
| `setup` | Inspection report for network/fleet, privileges, media/desktop or daemon. Keep CLI check, dry-run and explicit apply separate. Never infer permission to install from reading a suggestion. |
| `serve`, `launch`, `mcp`, `serve-protected` | Process entry points. Review the separate experimental protected listener lifecycle independently. No new public resource or deployment implied. |
| `watch audio`, `audio/playback`, `audio.playback`, `audio/mic`, `audio.mic`, `audio/recording`, `audio.recording` and keyed audio source spellings | For stream composition choose `playback.samples` or `recording.samples` and select an ID before the member. Use `.spectrum` explicitly for FFT output. A topology watch uses `.inventory`. |
| Display capture and preview, virtual console, file image/media and composed tracks | Use declared screen or console members. Keep file paths and `file://` as authorized source arguments. Preserve track mixing, gain, layout, acceleration and encoding options. No general file browser. |
| LinqR, codec, MIME and stream formats | Preserve typed records, JSON, NDJSON, CBOR, CBOR sequence, Protobuf, schema export, SSE, multipart, plain/ANSI text, images, WAV, AAC, MP3 and MP4 where supported. Encoding never selects a different resource or permission. |
| `GET /`, `/ui/*`, `GET/POST /api/v1/s2` | Discovery, embedded console and command/wire ingress. Keep routes stable. Update generated examples and UI queries. Test retired routes remain retired. |
| `GET /api/v1/codec`, `GET /api/v1/proto/{entity}` | Export schemas by versioned identity. Shared record layouts must not merge the meaning of two different operations. |
| `GET/PUT /api/v1/policy`, `GET /api/v1/koi`, `GET /api/v1/tile/{target}` | Administration and service projections. Preserve explicit local policy controls and child authorization for previews. |
| `GET /api/v1/member/{name}/{resource}`, Windows `POST /api/v1/member/{name}/metrics/{pin}` | Local broker routes for selected reads. Preserve narrow allowlists, pinning and member verification. A namespace rename cannot expand this API. |
| stdio MCP and `POST /mcp` | Preserve `s2_discover` and `s2_exec`. Canonicalize command and structured queries identically. Synchronous tool calls return guidance for unsupported streaming. |

## Policy migration is a release gate

The current policy model has separate read, stream, write and run grants. Preserve the most restrictive effective decision for each existing caller and operation, including explicit parent, child and per-instance overrides. Do not bulk-replace prefixes. Retain denied and locked outcomes. Require an explicit operator decision for any expansion.

| Existing identity | Proposed check |
| --- | --- |
| `system.telemetry.<domain>` | Bind each old core read or stream to its mapped summary, inventory and keyed paths. Keep specific permissions for `this`, `card`, `doctor`, `setup`, `explain`, `snapshot`, `diff` and `suitable`. |
| `system.services` write | Preserve its effective ceiling on all five scoped service actions before enabling run. An unrelated run grant must never enable a previously denied service mutation. |
| `system.audio.devices.recording` | Local-by-default recording inventory and stream protection follows the entire recording role, including default, explicit, combined, event and derived forms. Keep control checks per verb. |
| `system.audio.spectrum` and keyed playback paths | Separate FFT metadata from raw samples. The current pipeline shares the playback spectrum policy target. Recommend Local for new sample streams until independently authorized. Do not copy a spectrum grant into raw playback. |
| `system.display.capture`, `system.display.preview`, `system.display.virtual` | Retain Local defaults and key-specific overrides. An alias, preset, tile, monitor property or composition may never bypass the check. |
| `system.clipboard` and `system.clipboard.mime` | Keep local content, formats and writes. Keep streaming off by default. Check clear independently. |
| `system.console`, `system.file.read` | Preserve local-only screen and file-source defaults and disabled console mutations. Authorize all inputs before starting a pipeline. |
| `system.power.*`, `system.packages.*`, `system.conditions` and other split paths | Track the original grant for every moved child, especially thermal, battery, suggestion installation and update application. Include references, coverage rows and derived conditions. |

Any ambiguous override blocks migration of the affected operation. Reject unresolved authorizations. A policy preview should enumerate changed grants and their original source. Preserve a reversible copy of the policy with its matching binary and schema. An unavailable member route is a per-host failure. Ordinary HTTPS, a proxy hop and a forwarded header never establish membership.

## Decisions to review before implementation

| Decision | Recommendation | Why it matters |
| --- | --- | --- |
| Which old shorthand survives? | Keep the documented moniker set in the proposed manifest and `fleet/` as scope. Produce an explicit conversion report for existing scripts. | Today `lan/all` and `screen` are familiar. Retiring them is a material usability change. |
| Which keys are safe? | Use slash for simple IDs, brackets for dotted literals and scoped opaque IDs for unsafe native names. Require an unambiguous selector before admitting a new list. | Service names, condition IDs and socket IDs already contain punctuation. |
| Which read paths change shape? | Make summaries first-class LinqR records and use `.inventory` for enumeration. Split explicit sensitive content from parent reads. | Current clients depend on tables, fields and sometimes binary responses. |
| What does battery capacity mean? | Use `capacity` for current full Wh, `energy` for stored Wh, `charge` for percent and `runtime` for estimated seconds. Define `draw` as positive discharge and negative charging only when direction is proven. | Avoid unit confusion, sign guesses and fabricated combined runtime. |
| What deserves a separate subsystem? | Promote thermal. Retain combined diagnostics with scoped projections. Defer camera, printer, general interface inventory and battery calibration until there is provider evidence. | A design example cannot justify an advertised capability. |

### Suggested implementation sequence after approval

1. Freeze a sanitized baseline of old descriptors, aliases, example queries, schemas and policy outcomes. Produce a machine-readable catalog from the reviewed rows with explicit per-verb and per-provider contracts. Require unique namespace and moniker expansion, discoverability and round-trip tests.
2. Implement the common typed resolver and observation envelope in isolation. Compare old and proposed results against fixtures. No new external path until resolution, transport and authorization agree.
3. Exercise one default family and one aggregate family together. Use playback and recording for default selection and privacy, plus battery for incomplete and multi-pack observations. Test the empty removable bay, unbound provider, hot removal, two different capacities, peripheral-only system and stale evidence.
4. Move the remaining families by dependency. Migrate read models and conditions before readiness and workload consumers. Migrate actions only with dry-run parity and validated references. Update the CLI, ask examples, web console, MCP, policy editor and fleet broker together.
5. Establish an explicit wire/schema revision before changing result shapes. Preserve existing wire contracts until cutover. Reject unknown revisions and retain other peers' successes. Supply an offline conversion report for policy and scripts. Publish no hidden runtime aliases. Validate Windows, Linux and FreeBSD locally before any separately approved canary.

### Acceptance examples for the review

| Exercise | Required result |
| --- | --- |
| Compare `playback.volume`, `audio.playback.volume` and `system.audio.playback.volume` | Same canonical property, value, reference resolution and permission. |
| Default input disappears while a keyed input is watched | A keyed request never follows a different input. Default-following watches disclose rebinding. |
| Query a host with two packs at 10/20 Wh and 60/80 Wh | One summary at 70% and two inventory rows at 50% and 75%. |
| One pack seen, remaining enumeration unsuccessful | Presence true. Total and derived charge unknown unless reported independently. |
| Select `condition[thermal.pressure].severity` through CLI, HTTP and structured queries | One opaque key, one member, one policy decision. |
| Filter for a false boolean with unknowns in the fleet | Only proven negatives match. Preserve missing, denied and failed host outcomes. |
| Ask for service control with denied write and permitted run | Deny. A verb transition cannot widen access. |
| Combine a permitted display with a forbidden recording input | Reject the composition before capture starts. |
| Request a new summary from an older peer | Explicit unsupported revision or capability with partial successes intact. |

Use these criteria for regression testing and fleet acceptance. See [current limits](USAGE.md#boundaries) before deploying.
