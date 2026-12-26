# Normalized S² manifest

**Runtime registry · Resource revision 2**

[Standard](STANDARD.md) · [Using the registry](USAGE.md) · [Migration review](README.md)

The [registry](../../crates/s2-spec/src/manifest.rs) defines all 164 paths. Tests compare every address on this page to the registry. The third column records the source of each binding. `New` identifies an added projection. Use `describe` for the local contract and `capability.inventory` for caller-specific availability. A host can recognize an address without having the hardware, session or permission to use it.

- All canonical paths include `system.`. Each top-level child also registers its own short name, e.g. `system.clock` → `clock`. Additional nested monikers appear in **bold**. Structural parents exist for discovery only unless listed as readable.
- **One** is a single resource summary per responding host. **List** is its typed inventory, **Table** a related row set. Lists and tables are LinqR query targets. Existing type names carry their current fields, nullability and units unless an explicit conversion is given. Member columns are available on keyed records. Only declared members are independently addressable. **Ref** targets a resource ID. **Run** returns a plan or receipt. **Watch** declares a subscription. **RW** permits assignment through `set` where the adapter and policy allow it. Other readable nodes are read-only.
- For a keyed list at `R.inventory`, use `R/<id>` for the item and `R/<id>.field` for a declared property. The selector belongs to `R`. `k` in a selector below stands for the exact ID. **Both** in the notes permits the same property at the root and on the keyed item. Independent read and stream permissions still apply.
- A list with no defensible key is a **Table** until the adapter can supply one. Counts describe complete populations. Suppress aggregates when required inputs are missing. Availability, applicable verbs, limits and evidence are per provider, caller and session. Do not create an idle sampler for this manifest.

## Find a family

| Section | First-level heads | Additional monikers |
| --- | --- | --- |
| [Host and discovery](#host-fleet-and-discovery) | `host`, `peer`, `capability`, `condition`, `metric`, `diagnostics`, `events` | `hostname`, `card`, `doctor` |
| [Hardware and networking](#compute-devices-storage-and-networking) | `compute`, `device`, `storage`, `network` | `cpu`, `gpu`, `memory`, `volume`, `socket` |
| [Processes and services](#processes-and-services) | `process`, `service` | — |
| [Audio](#audio) | `audio` | `playback`, `recording` |
| [Display and desktop](#display-console-and-desktop) | `display`, `console`, `appearance`, `clipboard` | — |
| [Clock and runtime](#clock-session-and-runtime) | `clock`, `session`, `substrate` | — |
| [Power and thermal](#power-thermal-and-continuity) | `power`, `thermal` | [`battery`](#battery) |
| [Software maintenance](#software-maintenance) | `package`, `update` | — |

## Host, fleet and discovery

| Canonical path | Shape | Source binding | Resolution and intent |
| --- | --- | --- | --- |
| `system.host` | One · ThisRollup | `this` | Host facts, coverage, totals, exposure, health and findings. A leading `this` stays a scope. |
| `system.host.name` | RW string | `system.name` | **hostname**. Host label with existing privilege and reboot semantics. |
| `system.host.uptime` | seconds | ThisRollup.uptime_secs | Kernel uptime. Keep login and daemon clocks distinct. |
| `system.host.card` | One · MachineCard | `card` | **card**. Current host’s compact discovery projection. |
| `system.host.audit` | One · DoctorReport | `doctor` | **doctor**. Preserve finding IDs, severities, evidence and recommendations. |
| `system.peer` | One | New | Observer's discovery status and counts. Discovery can include the observer. |
| `system.peer.inventory` | List · MachineCard + watch | `lan`, `lan cards` | Discovered cards with trust, provenance, capability and route evidence. A label alone cannot authenticate a peer. |
| `system.capability` | One | New | Catalog revision and coverage for this caller. |
| `system.capability.inventory` | List · NamespaceCapabilityRow + watch | `capabilities` | Key by canonical namespace. Distinguish implementation, hardware, session, permission and setup. |
| `system.capability.transitions` | Stream · CapabilityTransition | New | Changes in authorized capability evidence, power and condition states. |
| `system.condition` | One | New | Counts by assessed severity and evidence coverage. |
| `system.condition.inventory` | List · Condition + watch | `system.conditions` | Key by stable condition ID. `condition[thermal.pressure]` selects one row. |
| `system.metric` | One | New | Coverage of available metric families. |
| `system.metric.inventory` | List · MetricSample + watch | `metrics` | Key by metric ID, e.g. `metric[cpu.total]`. Keep unit, utilization ratio and pressure. |
| `system.diagnostics` | Table · DiagnosticReading | `system.diagnostics` | Combined diagnostic view over observed sensors, drive health, energy and video profiles. No implied key. |
| `system.events` | Watch · SystemEventRecord | `system.events` | Authorized OS changes. Category, target and event are data. No watch side effect on a host read. |

Keep the current condition IDs stable as data keys. They are `power.supply`, `battery.reserve`, `continuity.reliability`, `power.schedule`, `maintenance.reboot`, `sleep.availability`, `wake.availability`, `thermal.pressure`, `memory.pressure` and `graphics.memory`. Remap any source links separately. The interpretation of `condition[battery.reserve]` draws on battery facts. `power.readiness` projects the relevant conditions and `suitable` makes a workload-specific decision.

## Compute, devices, storage and networking

| Canonical path | Shape | Source binding | Resolution and intent |
| --- | --- | --- | --- |
| `system.compute.cpu` | One | ThisRollup CPU fields | **cpu**. Brand, physical cores, logical CPUs and measured utilization. Existing `cpu` accepts the entire metrics domain. |
| `system.compute.cpu.usage` | ratio | ThisRollup.cpu_usage_ratio | Host sample. Keep the observing interval in details. |
| `system.compute.gpu` | One | ThisRollup GPU fields | **gpu**. Count and primary identity when known. Keep heterogeneous device budgets separate. |
| `system.compute.gpu.inventory` | List · DeviceRecord | `devices where class=gpu` | Typed subset keyed by device ID. Do not assume a stable join to a memory pool. |
| `system.compute.memory` | One | ThisRollup memory fields | **memory**. Report DRAM and VRAM separately, with evidence for each. |
| `system.compute.memory.inventory` | List · MemoryPool + watch | `memory` | Per pool. Preserve DRAM vs VRAM, measurement kind, capacity-only and OS budget semantics. |
| `system.device` | One | New | Hardware discovery summary by class and coverage. |
| `system.device.inventory` | List · DeviceRecord + watch | `devices` | Hardware topology including bus, ports, parent, binding state, driver service and observed exports. |
| `system.device/k.exports` | Table · DeviceExport | `exports` in device queries | Preserve existential `having exports` and target references. |
| `system.storage` | One | ThisRollup storage totals | Volume totals with existing deduplication. Physical drive count is a separate fact. |
| `system.storage.volume` | One | New | Mounted volume coverage. **volume** always means storage. |
| `system.storage.volume.inventory` | List · StorageVolume + watch | `storage` | Volume ID, filesystem, capacity, snapshot capability and provenance. |
| `system.storage.drive.health` | Table · DiagnosticReading | Drive diagnostics | Only observed drive-health facts. Never invent drive identities from volume labels. |
| `system.compute.gpu.acceleration` | Table · DiagnosticReading | Video diagnostics | Driver-advertised profiles. Availability of a profile alone cannot prove an encoder works. |
| `system.network.socket` | One | ThisRollup socket fields | **socket**. Listener and wildcard counts. |
| `system.network.socket.inventory` | List · SocketBinding + watch | `sockets` | Binding ID, owner, protocol, endpoint and exposure. Encode native IDs containing punctuation losslessly. |

Keep `having pools` on the memory inventory as a filter on the pool itself. The two diagnostic subsets are named projections of `system.diagnostics`. They add no probes. The aggregate view retains all categories, including those without stable keys. A NIC seen by Wake-on-LAN or hardware discovery does not establish a complete network-interface provider.

## Processes and services

| Canonical path | Shape | Source binding | Resolution and intent |
| --- | --- | --- | --- |
| `system.process` | One | ThisRollup process total | Current count. PID lifetime is bounded by the observation. |
| `system.process.inventory` | List · ProcessRecord + watch | `processes` | PID, parent, status and working set. Keep PID reuse visible. |
| `system.service` | One | ThisRollup service fields | Running and total counts. No implicit default service. |
| `system.service.inventory` | List · ServiceRecord + watch | `services` | Service IDs, state, configuration, exposure and dependency evidence. |
| `system.service/k.dependencies` | Table · ServiceDependency | `dependencies`, `deps` in service queries | Retain `having dependencies`. Direct dependency edges differ from the transitive impact returned by `explain`. |
| `system.service/k.start` | Run | `service <id> start` | Explicit target. |
| `system.service/k.stop` | Run | `service <id> stop` | Explicit target. |
| `system.service/k.restart` | Run | `service <id> restart` | Preserve dry-run, impact and receipt. |
| `system.service/k.enable` | Run | `service <id> enable` | Change startup configuration. |
| `system.service/k.disable` | Run | `service <id> disable` | Change startup configuration. |

Service controls need a deliberate policy migration from the current `system.services` write check. See the [review](README.md). An inventory read grants no action.

## Audio

| Canonical path | Shape | Source binding | Resolution and intent |
| --- | --- | --- | --- |
| `system.audio` | One | `system.audio` | Summary by direction. Restrict each child independently. |
| `system.audio.inventory` | List · AudioDeviceRecord + watch | `system.audio.devices` | Union of authorized directional inventories. Qualify IDs by direction. Report partial coverage where allowed. |
| `system.audio.playback` | One | New grouping | **playback**. Default output summary, inventory and coverage. |
| `system.audio.playback.supported` | bool | New | Platform support for this role. |
| `system.audio.playback.present` | bool | New | Positive endpoint presence in this direction. |
| `system.audio.playback.available` | bool | New | A usable endpoint in the current session. |
| `system.audio.playback.active` | bool | New | Observed session activity. Both where measurable. |
| `system.audio.playback.count` | integer | New | Complete endpoint total in this direction. |
| `system.audio.playback.inventory` | List · AudioDeviceRecord + watch | `system.audio.devices.playback` | Output endpoints only. |
| `system.audio.playback.default` | RW ref | `system.audio.device.playback` | Validated playback ID. |
| `system.audio.playback.volume` | RW ratio | `system.audio.volume` | Both. Follow selected output. |
| `system.audio.playback.muted` | RW bool | `system.audio.muted` | Both. Follow selected output. |
| `system.audio.playback.spectrum` | Watch · AudioSpectrumFrame | `system.audio.spectrum` | Both. FFT bands, energy, beat and channel options. |
| `system.audio.playback.samples` | Watch · audio samples | Playback media input | Both. PCM source for WAV or composition. Authorize separately from spectrum. |
| `system.audio.recording` | One | New grouping | **recording**. Default input summary, inventory and coverage. Includes virtual inputs. |
| `system.audio.recording.supported` | bool | New | Platform support for this role. |
| `system.audio.recording.present` | bool | New | Positive endpoint presence in this direction. |
| `system.audio.recording.available` | bool | New | A usable endpoint in the current session. |
| `system.audio.recording.active` | bool | New | Observed session activity. Both where measurable. |
| `system.audio.recording.count` | integer | New | Complete endpoint total in this direction. |
| `system.audio.recording.inventory` | List · AudioDeviceRecord + watch | `system.audio.devices.recording` | Recording endpoints only. |
| `system.audio.recording.default` | RW ref | `system.audio.device.recording` | Validated recording ID. |
| `system.audio.recording.volume` | RW ratio | `audio.devices.recording/k.volume` | Both. Follow selected input. |
| `system.audio.recording.muted` | RW bool | `audio.devices.recording/k.muted` | Both. Follow selected input. |
| `system.audio.recording.spectrum` | Watch · AudioSpectrumFrame | `audio.devices.recording/k.spectrum` | Both. Preserve microphone policy for every spelling. |
| `system.audio.recording.samples` | Watch · audio samples | Recording media input | Both. Local by default. |

Active input means an observed capture session. A mute flag, selected default or silent spectrum cannot answer that question. Keyed records retain ID, name, direction, connection, default flag, layout, channels and sample rate. Protect native IDs. On the combined inventory use a qualified reference to the directional owner for control. Resolve old `audio.devices/k`, including volume and mute, only with verified direction during migration. A bare `watch audio` currently means topology in one context and a media source with an output format in another. Require explicit `audio.inventory` or `playback.samples`.

## Display, console and desktop

| Canonical path | Shape | Source binding | Resolution and intent |
| --- | --- | --- | --- |
| `system.display` | One | `system.display` | Display summary with primary identity, dimensions and count. |
| `system.display.inventory` | List · DisplayMonitorRecord + watch | `system.display.monitors` | Monitor geometry, refresh, scaling and primary status. |
| `system.display.primary` | Ref | Display summary | Explicit primary monitor. No first-row fallback. |
| `system.display.width` | pixels | Monitor width | Both. Primary width in pixels. |
| `system.display.height` | pixels | Monitor height | Both. Primary height in pixels. |
| `system.display.capture` | Image + watch | `system.display.capture` | Both. Primary or explicit monitor, width, color mode, compression and cadence. |
| `system.display.preview` | Image + watch | `system.display.preview` | Both. Documented color-thumbnail preset. Preserve its distinct policy check. |
| `system.display.virtual` | One | `system.display.virtual` | Virtual display availability and backend readiness. Status does not activate a display. |
| `system.console` | One | New grouping | Active virtual terminal metadata only. |
| `system.console.inventory` | List · ConsoleVtRecord + watch | `system.console.vts` | Virtual terminals, geometry, active flag and readability. |
| `system.console.screen` | ConsoleScreen + watch | `system.console`, `console/k` | Both. Authorized active or selected terminal content with incremental updates. |
| `system.appearance` | One + watch | `system.appearance` | Session theme, background and foreground. |
| `system.appearance.theme` | RW enum | `system.appearance.theme` | Session theme preference. |
| `system.appearance.background.image` | RW path | `system.appearance.background.image` | Image path and fit option. |
| `system.appearance.background.color` | RW color | `system.appearance.background.color` | Solid background color. |
| `system.appearance.foreground.color` | RW color | `system.appearance.foreground.color` | Platform foreground or accent role, qualified in details. |
| `system.clipboard` | One | New grouping | Protected clipboard status. Reading the parent does not fetch a payload. |
| `system.clipboard.content` | RW blob + watch | `system.clipboard` | Explicit MIME payload with negotiated format. Stream disabled by default. |
| `system.clipboard.formats` | Table · ClipboardMimeEntry + watch | `system.clipboard.mime` | Offered MIME types. Each format represents the same clipboard contents. |
| `system.clipboard.clear` | Run | `system.clipboard.clear` | Explicit clear operation. |

Display migration sends `display.capture/k` and `display.monitors/k.capture` to `display/k.capture`. Apply the same transformation to preview. `display/k` reads the monitor record. A topology watch subscribes to `display.inventory`. The user must request pixels explicitly. The same distinction applies to console metadata and screen content.

## Clock, session and runtime

| Canonical path | Shape | Source binding | Resolution and intent |
| --- | --- | --- | --- |
| `system.clock` | One | `system.clock` | Wall-clock summary. |
| `system.clock.utc` | datetime | `system.clock.utc` | UTC timestamp. |
| `system.clock.local` | datetime | `system.clock.local` | Timestamp including local offset. |
| `system.clock.timezone` | RW timezone | `system.clock.timezone` | Provider-recognized time zone identifier. |
| `system.clock.ntp` | One | `system.clock.ntp` | FreeBSD already supplies a grouped read of sync status and server. |
| `system.clock.ntp.synced` | bool | `system.clock.ntp.synced` | Observed synchronization status. |
| `system.clock.ntp.server` | string | `system.clock.ntp.server` | Mark active versus configured peer in details. |
| `system.clock.sync` | Run | `system.clock.sync` | Resynchronize, optionally with the supplied server. |
| `system.session` | One | `system.session` | Interactive sessions, primary user, lock state, active count and start time. |
| `system.session.inventory` | List · SessionEntry | SessionOverview.sessions | Key by session ID. Preserve seat, type and remote status. |
| `system.session.uptime` | seconds | `system.session.uptime` | Both. Primary session duration. Additional fields move to the summary. |
| `system.session.locked` | bool | SessionOverview.locked | Both. Primary session lock state. |
| `system.session.lock` | Run | `system.session.lock` | Active graphical session only. No inferred ability to lock arbitrary sessions. |
| `system.substrate` | One | `system.substrate` | Daemon version, process, start time, supervisor, elevation and restart capability. Protect user and path fields. |
| `system.substrate.uptime` | seconds | `system.substrate.uptime` | Current daemon lifetime. Other fields remain on the parent. |
| `system.substrate.restart` | Run | `system.substrate.restart` | Native supervisor and receipt semantics. |

## Power, thermal and continuity

| Canonical path | Shape | Source binding | Resolution and intent |
| --- | --- | --- | --- |
| `system.power` | One | `system.power`, `system.power.telemetry` | Unified summary of status, plan, supply, sleep, battery and pending operations. Preserve a queryable projection. |
| `system.power.source` | enum | PowerTelemetry.source | External, battery or mixed. Unknown when unresolved. Protect draining loads even when an adapter is online. |
| `system.power.external.online` | bool | New | External supply reported online. Keep physical connection separate if observable. |
| `system.power.plan` | string | PowerTelemetry.plan | Selected OS power plan. |
| `system.power.governor` | string | PowerTelemetry.governor | Report governor only when identifiable. |
| `system.power.sleep.states` | set | PowerTelemetry.sleep_states | Advertised sleep modes with documented OS mapping. |
| `system.power.sleep.supported` | bool | PowerStatus.supports_suspend | OS support for suspend. |
| `system.power.sleep.available` | bool | PowerTelemetry.suspend_available | Current suspend availability. Use readiness for inhibitor assessment. |
| `system.power.hibernate.available` | bool | PowerTelemetry.hibernate_available | Observation only. No new hibernate action. |
| `system.power.inhibitors` | Table · PowerInhibitor | `system.power.inhibitors` | Scope, effect and holder class. Do not expose unfiltered application reasons. |
| `system.power.history` | Table · PowerEvent | `system.power.history` | Ordered evidence of boots and endings. A missing record cannot establish a crash. |
| `system.power.coverage` | Table · PowerCoverage | `system.power.coverage` | Per-feature coverage view backed by the same evidence as details. |
| `system.power.readiness` | One · PowerReadiness | `system.power.readiness` | Retain sleep, wake, workload, history and evidence columns as a queryable summary. |
| `system.power.reboot_required` | bool | `system.power.reboot_required` | Scalar. Reasons move to the adjacent property and details. |
| `system.power.reboot_reasons` | string list | PowerStatus.reboot_reasons | Known reasons, with observed coverage. |
| `system.power.pending` | PendingPowerAction | PowerStatus.pending_action | The scheduled transition, origin and timing. |
| `system.power.wake_on_lan` | One | `system.power.wol` | Readiness and qualifying interface count. |
| `system.power.wake_on_lan.inventory` | List · WolNicInfo | PowerStatus.wol_nics | Key by interface within this host. Protect addressing details. |
| `system.power.wake_on_lan.cache` | Table · WolCacheEntry | `system.power.wol.cache` | Last-seen targets, age and origin. Never authority for peer trust. |
| `system.power.reboot` | Run | `system.power.reboot`, `system.power.restart` | Schedule a host reboot. Preserve delay and cancellation. |
| `system.power.shutdown` | Run | `system.power.shutdown`, `system.power.poweroff` | Schedule shutdown. |
| `system.power.suspend` | Run | `system.power.suspend`, `system.power.sleep` | Suspend action. `sleep` is the proposed observation branch. |
| `system.power.cancel` | Run | `system.power.cancel` | Cancel a pending power action. |
| `system.power.wake` | Run | `system.power.wake` | Send a Wake-on-LAN packet to an explicit or resolved target. |
| `system.thermal` | One | New | Temperature coverage and pressure summary across CPU, GPU and zones. |
| `system.thermal.readings` | Table · ThermalReading | `system.power.thermal` | Temperature, limits, headroom, throttling and component. Sensor labels need not be unique. |
| `system.thermal.pressure` | enum | Condition thermal.pressure | Project the same assessment used by readiness and suitability. |

Power summary queries expose typed paths such as `battery.charge` and `external.online`. Migrate the old flat columns explicitly. In particular `battery_present` → `battery.present`, `battery_count` → `battery.count`, `battery_state` → `battery.state` and `battery_percent` → `battery.charge`. Keep `PowerReadiness` as a versioned consumer projection until the fleet reader and recommender migrate together. Power coverage must track the new evidence names.

### Battery

| Canonical path | Shape | Source binding | Resolution and intent |
| --- | --- | --- | --- |
| `system.power.battery` | One | New | **battery**. Summary with inventory coverage, including hosts with no readable packs. |
| `system.power.battery.inventory` | List · BatteryReading | `system.power.batteries` | Observed system packs only. Exclude peripheral batteries and UPS devices. Use opaque IDs scoped to the observation. |
| `system.power.battery.supported` | bool | New | Hardware capability with independent evidence. |
| `system.power.battery.present` | bool | battery_present | Both. Any confirmed pack establishes presence. Absence requires a current complete negative. |
| `system.power.battery.count` | integer | battery_count | Confirmed installed total. Observed lower bounds belong in details. |
| `system.power.battery.state` | enum | battery_state, state | Both. Charging, discharging, full, idle or mixed. Unknown when evidence is insufficient. |
| `system.power.battery.charge` | percent | battery_percent, percent | Both. Aggregate usable energy divided by current full energy × 100. |
| `system.power.battery.capacity` | Wh | full_wh | Both. Usable capacity at full charge, summed over a complete set. |
| `system.power.battery.design_capacity` | Wh | design_wh | Both. Rated design capacity. Sum compatible packs. |
| `system.power.battery.energy` | Wh | energy_wh | Both. Energy currently stored. Sum compatible packs. |
| `system.power.battery.health` | percent | battery_health_percent, health_percent | Both. Total full divided by total design capacity × 100. |
| `system.power.battery.draw` | W | battery_watts, watts | Both. Positive when discharging, negative when charging. Mixed or unobserved flow gives null. |
| `system.power.battery.voltage` | V | voltage_v | Both. Unique pack only at root. |
| `system.power.battery.temperature` | °C | temperature_c | Both. Highest temperature with complete coverage. Identify partial observations separately. |
| `system.power.battery.cycles` | integer | cycle_count | Both. Unique pack only at root. |
| `system.power.battery.runtime` | seconds | time_remaining_minutes | Both. Estimated time to depletion, converted from minutes. No sum of individual durations. |
| `system.power.battery.time_to_full` | seconds | time_to_full_minutes | Both. Estimated time to full charge. Require applicable flow. |
| `system.power.battery.critical` | bool | battery_critical, critical | Both. Preserve positive OS or pack evidence. A negative requires adequate coverage. |

Use reported host aggregates when independently valid, with origin, age and limitations. Never average percentages or combine relative capacities with Wh. Zero or missing denominators yield unknown. Keep state, runtime and critical-charge safeguards independent. A current empty slot can justify `present=false` for a known single-bay host. A slot without a pack is not a zero-charge pack. A provider that observes bays may expose slot evidence in details. An absent pack has no current inventory identity. A stale key cannot be rebound to a replacement pack.

[Battery investigation](../findings/battery-evidence.md) documents two real failure modes. Its earlier flat-field proposal is historical. Use evidence metadata and the coverage view for measurement availability. The registry does not add a second battery-specific telemetry state machine.

## Software maintenance

| Canonical path | Shape | Source binding | Resolution and intent |
| --- | --- | --- | --- |
| `system.package` | One | New grouping | Installed package summary by provider and coverage. |
| `system.package.inventory` | List · PackageRecord | `system.packages` | Use an unambiguous host-scoped ID across managers, architectures and origins. |
| `system.package.updates` | Table · PackageRecord | `system.packages.updates` | Pending package versions. A check never initiates an upgrade. |
| `system.package.manager` | One | New grouping | Provider capabilities and active selection, where known. |
| `system.package.manager.inventory` | List · PackageManagerInfo | `system.packages.managers` | Detected managers keyed by provider name, with supported operations. |
| `system.package.suggestion` | One | New grouping | Optional enhancements relevant to the current machine. |
| `system.package.suggestion.inventory` | List · PackageSuggestion | `system.packages.suggestions` | Feature IDs with evidence, benefit, provider and installability. |
| `system.package.suggestion.install` | Run | `system.packages.suggestions.install` | Resolve feature IDs again on the target. Preserve the explicit action's all-installable behavior when no IDs are supplied. |
| `system.package.refresh` | Run | `system.packages.refresh` | Refresh metadata. |
| `system.package.upgrade` | Run | `system.packages.upgrade` | Upgrade packages through the host provider. |
| `system.package.install` | Run | `system.packages.install` | Named package through native manager. |
| `system.package.remove` | Run | `system.packages.remove` | Remove named package with native safeguards. |
| `system.update` | One · SystemUpdateStatus + watch | `system.update` | Whole-system status, tracks, software, security, firmware, reboot evidence and active job. |
| `system.update.check` | Run | `system.update.check` | Explicit check, including firmware where supported. |
| `system.update.apply` | Run | `system.update.run` | Start an asynchronous scoped job. Preserve scope and reboot options and job receipts. |

The package view answers what is installed and what the manager can change. The update view reports coordinated maintenance across tracks. A suggestion never authorizes installation.

## Outside the resource tree

Keep command words, scoping, nested LinqR relations, output formats and transports orthogonal to the tree. The [surface review](README.md) records their destinations, current aliases, policy-only names and acceptance cases. Neither transport-only routes nor arbitrary file paths are queryable resources.
