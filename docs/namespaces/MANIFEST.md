# Resource manifest

This is the address book for the current S² development build. The [Catalog](../../crates/s2-spec/src/catalog.rs) composes the ten [context modules](../../crates/s2-spec/src/context/). The [boundary tests](../../crates/s2-engine/tests/architecture_boundaries.rs) compare each row below with its declaration, including the context, shape, value type and default ceilings.

Use `s2 describe <path>` for the local backend and `s2 capability.inventory` for availability under your current policy. A declaration alone says nothing about a particular host's hardware or your permission to use it.

- `/k` marks an instance key. For example, `system.service/k.dependencies` becomes `service[Spooler].dependencies` for one service.
- The last column lists the node's declared ceilings in **read / stream / write / run** order. The active posture, explicit overrides, source checks and safety lock determine effective access. A stream ceiling alone does not imply a watch implementation.
- See the [shape and addressing rules](STANDARD.md), [examples](USAGE.md) and [security model](../../SECURITY.md).

Use `s2 describe power.policy --json` to see an operation contract. Use `power.policy plan awake` or `power.policy plan restore` to preview. Replace `plan` with `do` to commit. A machine may permit inspection while denying changes. Each destination checks the caller, active policy, safety lock and native privileges before it changes settings.

## Host

Nested monikers include `hostname` → `system.host.name`, `card` → `system.host.card`, `doctor` → `system.host.audit`.

| Canonical path | Shape | Value | Read / stream / write / run |
| --- | --- | --- | --- |
| `system.host` | Root | `HostRollup` | mesh / mesh / off / off |
| `system.host.name` | Control | `string` | mesh / mesh / local / off |
| `system.host.uptime` | Read | `seconds` | mesh / mesh / off / off |
| `system.host.card` | Root | `MachineCard` | mesh / mesh / off / off |
| `system.host.audit` | Root | `DoctorReport` | mesh / mesh / off / off |

## Compute

Nested monikers include `cpu` → `system.compute.cpu`, `gpu` → `system.compute.gpu`, `memory` → `system.compute.memory`.

| Canonical path | Shape | Value | Read / stream / write / run |
| --- | --- | --- | --- |
| `system.compute.cpu` | Root | `object` | mesh / mesh / off / off |
| `system.compute.cpu.usage` | Read | `ratio` | mesh / mesh / off / off |
| `system.compute.gpu` | Root | `object` | mesh / mesh / off / off |
| `system.compute.gpu.inventory` | Inventory | `DeviceRecord` | mesh / mesh / off / off |
| `system.compute.memory` | Root | `object` | mesh / mesh / off / off |
| `system.compute.memory.inventory` | Inventory | `MemoryPool` | mesh / mesh / off / off |
| `system.compute.gpu.acceleration` | Table | `DiagnosticReading` | mesh / mesh / off / off |

## Storage

| Canonical path | Shape | Value | Read / stream / write / run |
| --- | --- | --- | --- |
| `system.storage` | Root | `object` | mesh / mesh / off / off |
| `system.storage.volume` | Root | `object` | mesh / mesh / off / off |
| `system.storage.volume.inventory` | Inventory | `StorageVolume` | mesh / mesh / off / off |
| `system.storage.drive.health` | Table | `DiagnosticReading` | mesh / mesh / off / off |

## Device

| Canonical path | Shape | Value | Read / stream / write / run |
| --- | --- | --- | --- |
| `system.device` | Root | `object` | mesh / mesh / off / off |
| `system.device.inventory` | Inventory | `DeviceRecord` | mesh / mesh / off / off |
| `system.device/k.exports` | Table | `DeviceExport` | mesh / mesh / off / off |

## Runtime

| Canonical path | Shape | Value | Read / stream / write / run |
| --- | --- | --- | --- |
| `system.process` | Root | `object` | mesh / mesh / off / off |
| `system.process.inventory` | Inventory | `ProcessRecord` | mesh / mesh / off / off |
| `system.service` | Root | `object` | mesh / mesh / off / off |
| `system.service.inventory` | Inventory | `ServiceRecord` | mesh / mesh / off / off |
| `system.service/k.dependencies` | Table | `ServiceDependency` | mesh / mesh / off / off |
| `system.service/k.start` | Action | `receipt` | off / off / off / local |
| `system.service/k.stop` | Action | `receipt` | off / off / off / local |
| `system.service/k.restart` | Action | `receipt` | off / off / off / local |
| `system.service/k.enable` | Action | `receipt` | off / off / off / local |
| `system.service/k.disable` | Action | `receipt` | off / off / off / local |
| `system.session` | Root | `object` | mesh / mesh / off / off |
| `system.session.inventory` | Inventory | `SessionEntry` | mesh / mesh / off / off |
| `system.session.uptime` | Read | `seconds` | mesh / mesh / off / off |
| `system.session.locked` | Read | `bool` | local / local / off / off |
| `system.session.lock` | Action | `receipt` | off / off / off / local |
| `system.substrate` | Root | `object` | mesh / mesh / off / off |
| `system.substrate.uptime` | Read | `seconds` | mesh / mesh / off / off |
| `system.substrate.restart` | Action | `receipt` | off / off / off / local |

## Network

Nested monikers include `socket` → `system.network.socket`.

| Canonical path | Shape | Value | Read / stream / write / run |
| --- | --- | --- | --- |
| `system.peer` | Root | `object` | mesh / mesh / off / off |
| `system.peer.inventory` | Inventory | `MachineCard` | mesh / mesh / off / off |
| `system.network.socket` | Root | `object` | mesh / mesh / off / off |
| `system.network.socket.inventory` | Inventory | `SocketBinding` | mesh / mesh / off / off |

## Power

Nested monikers include `battery` → `system.power.battery`.

| Canonical path | Shape | Value | Read / stream / write / run |
| --- | --- | --- | --- |
| `system.power` | Root | `object` | mesh / mesh / off / off |
| `system.power.source` | Read | `enum` | mesh / mesh / off / off |
| `system.power.external.online` | Read | `bool` | mesh / mesh / off / off |
| `system.power.policy` | Read | `PowerPolicyReport` | mesh / mesh / off / off |
| `system.power.policy.awake` | Action | `receipt` | off / off / off / local |
| `system.power.policy.restore` | Action | `receipt` | off / off / off / local |
| `system.power.plan` | Read | `string` | mesh / mesh / off / off |
| `system.power.governor` | Read | `string` | mesh / mesh / off / off |
| `system.power.sleep.states` | Read | `set` | mesh / mesh / off / off |
| `system.power.sleep.supported` | Read | `bool` | mesh / mesh / off / off |
| `system.power.sleep.available` | Read | `bool` | mesh / mesh / off / off |
| `system.power.hibernate.available` | Read | `bool` | mesh / mesh / off / off |
| `system.power.inhibitors` | Table | `PowerInhibitor` | mesh / mesh / off / off |
| `system.power.history` | Table | `PowerEvent` | mesh / mesh / off / off |
| `system.power.coverage` | Table | `PowerCoverage` | mesh / mesh / off / off |
| `system.power.readiness` | Root | `PowerReadiness` | mesh / mesh / off / off |
| `system.power.reboot_required` | Read | `bool` | mesh / mesh / off / off |
| `system.power.reboot_reasons` | Read | `string list` | mesh / mesh / off / off |
| `system.power.pending` | Read | `PendingPowerAction` | mesh / mesh / off / off |
| `system.power.wake_on_lan` | Root | `object` | mesh / mesh / off / off |
| `system.power.wake_on_lan.inventory` | Inventory | `WolNicInfo` | mesh / mesh / off / off |
| `system.power.wake_on_lan.cache` | Table | `WolCacheEntry` | mesh / mesh / off / off |
| `system.power.reboot` | Action | `receipt` | off / off / off / local |
| `system.power.shutdown` | Action | `receipt` | off / off / off / local |
| `system.power.suspend` | Action | `receipt` | off / off / off / local |
| `system.power.cancel` | Action | `receipt` | off / off / off / local |
| `system.power.wake` | Action | `receipt` | off / off / off / local |
| `system.thermal` | Root | `object` | mesh / mesh / off / off |
| `system.thermal.readings` | Table | `ThermalReading` | mesh / mesh / off / off |
| `system.thermal.pressure` | Read | `enum` | mesh / mesh / off / off |
| `system.power.battery` | Root | `object` | mesh / mesh / off / off |
| `system.power.battery.inventory` | Inventory | `BatteryReading` | mesh / mesh / off / off |
| `system.power.battery.supported` | Read | `bool` | mesh / mesh / off / off |
| `system.power.battery.present` | Read | `bool` | mesh / mesh / off / off |
| `system.power.battery.count` | Read | `integer` | mesh / mesh / off / off |
| `system.power.battery.state` | Read | `enum` | mesh / mesh / off / off |
| `system.power.battery.charge` | Read | `percent` | mesh / mesh / off / off |
| `system.power.battery.capacity` | Read | `Wh` | mesh / mesh / off / off |
| `system.power.battery.design_capacity` | Read | `Wh` | mesh / mesh / off / off |
| `system.power.battery.energy` | Read | `Wh` | mesh / mesh / off / off |
| `system.power.battery.health` | Read | `percent` | mesh / mesh / off / off |
| `system.power.battery.draw` | Read | `W` | mesh / mesh / off / off |
| `system.power.battery.voltage` | Read | `V` | mesh / mesh / off / off |
| `system.power.battery.temperature` | Read | `°C` | mesh / mesh / off / off |
| `system.power.battery.cycles` | Read | `integer` | mesh / mesh / off / off |
| `system.power.battery.runtime` | Read | `seconds` | mesh / mesh / off / off |
| `system.power.battery.time_to_full` | Read | `seconds` | mesh / mesh / off / off |
| `system.power.battery.critical` | Read | `bool` | mesh / mesh / off / off |

## Packages

| Canonical path | Shape | Value | Read / stream / write / run |
| --- | --- | --- | --- |
| `system.package` | Root | `object` | mesh / mesh / off / off |
| `system.package.inventory` | Inventory | `PackageRecord` | mesh / mesh / off / off |
| `system.package.updates` | Table | `PackageRecord` | mesh / mesh / off / off |
| `system.package.updates.install` | Action | `receipt` | off / off / off / local |
| `system.package.manager` | Root | `object` | mesh / mesh / off / off |
| `system.package.manager.inventory` | Inventory | `PackageManagerInfo` | mesh / mesh / off / off |
| `system.package.suggestion` | Root | `object` | mesh / mesh / off / off |
| `system.package.suggestion.inventory` | Inventory | `PackageSuggestion` | mesh / mesh / off / off |
| `system.package.suggestion.install` | Action | `receipt` | off / off / off / local |
| `system.package.refresh` | Action | `receipt` | off / off / off / local |
| `system.package.upgrade` | Action | `receipt` | off / off / off / local |
| `system.package.install` | Action | `receipt` | off / off / off / local |
| `system.package.remove` | Action | `receipt` | off / off / off / local |
| `system.update` | Root | `SystemUpdateStatus` | mesh / mesh / off / off |
| `system.update.check` | Action | `receipt` | off / off / off / local |
| `system.update.install` | Action | `receipt` | off / off / off / local |

## Desktop

The [pipeline inventory](USAGE.md#active-media-pipelines) belongs to the serving engine. [Audio ducking](../HOWTO.md#mix-and-duck-audio) and [motion pre-roll](../HOWTO.md#keep-the-seconds-before-motion) require permission for every data and control input.

Nested monikers include `playback` → `system.audio.playback`, `recording` → `system.audio.recording`.

| Canonical path | Shape | Value | Read / stream / write / run |
| --- | --- | --- | --- |
| `system.media.pipeline` | Root | `object` | local / local / off / off |
| `system.media.pipeline.inventory` | Inventory | `MediaPipelineRecord` | local / local / off / off |
| `system.audio` | Root | `object` | local / local / off / off |
| `system.audio.inventory` | Inventory | `AudioDeviceRecord` | local / local / off / off |
| `system.audio.playback` | Root | `object` | mesh / mesh / off / off |
| `system.audio.playback.supported` | Read | `bool` | mesh / mesh / off / off |
| `system.audio.playback.present` | Read | `bool` | mesh / mesh / off / off |
| `system.audio.playback.available` | Read | `bool` | mesh / mesh / off / off |
| `system.audio.playback.active` | Read | `bool` | mesh / mesh / off / off |
| `system.audio.playback.count` | Read | `integer` | mesh / mesh / off / off |
| `system.audio.playback.inventory` | Inventory | `AudioDeviceRecord` | mesh / mesh / off / off |
| `system.audio.playback.default` | Control | `ref` | mesh / mesh / local / off |
| `system.audio.playback.volume` | Control | `ratio` | mesh / mesh / local / off |
| `system.audio.playback.muted` | Control | `bool` | mesh / mesh / local / off |
| `system.audio.playback.spectrum` | Stream | `AudioSpectrumFrame` | off / mesh / off / off |
| `system.audio.playback.samples` | Stream | `audio samples` | off / local / off / off |
| `system.audio.recording` | Root | `object` | local / local / off / off |
| `system.audio.recording.supported` | Read | `bool` | local / local / off / off |
| `system.audio.recording.present` | Read | `bool` | local / local / off / off |
| `system.audio.recording.available` | Read | `bool` | local / local / off / off |
| `system.audio.recording.active` | Read | `bool` | local / local / off / off |
| `system.audio.recording.count` | Read | `integer` | local / local / off / off |
| `system.audio.recording.inventory` | Inventory | `AudioDeviceRecord` | local / local / off / off |
| `system.audio.recording.default` | Control | `ref` | local / local / local / off |
| `system.audio.recording.volume` | Control | `ratio` | local / local / local / off |
| `system.audio.recording.muted` | Control | `bool` | local / local / local / off |
| `system.audio.recording.spectrum` | Stream | `AudioSpectrumFrame` | off / local / off / off |
| `system.audio.recording.samples` | Stream | `audio samples` | off / local / off / off |
| `system.display` | Root | `object` | mesh / mesh / off / off |
| `system.display.inventory` | Inventory | `DisplayMonitorRecord` | mesh / mesh / off / off |
| `system.display.primary` | Read | `Ref` | mesh / mesh / off / off |
| `system.display.width` | Read | `pixels` | mesh / mesh / off / off |
| `system.display.height` | Read | `pixels` | mesh / mesh / off / off |
| `system.display.capture` | Read | `Image` | local / local / off / off |
| `system.display.preview` | Read | `Image` | local / local / off / off |
| `system.display.virtual` | Root | `object` | local / local / off / off |
| `system.console` | Root | `object` | local / local / off / off |
| `system.console.inventory` | Inventory | `ConsoleVtRecord` | local / local / off / off |
| `system.console.screen` | Read | `ConsoleScreen` | local / local / off / off |
| `system.appearance` | Root | `object` | mesh / mesh / off / off |
| `system.appearance.theme` | Control | `enum` | mesh / mesh / local / off |
| `system.appearance.background.image` | Control | `path` | mesh / mesh / local / off |
| `system.appearance.background.color` | Control | `color` | mesh / mesh / local / off |
| `system.appearance.foreground.color` | Control | `color` | mesh / mesh / local / off |
| `system.clipboard` | Root | `object` | local / off / off / off |
| `system.clipboard.content` | Control | `blob` | local / off / local / off |
| `system.clipboard.formats` | Table | `ClipboardMimeEntry` | local / off / off / off |
| `system.clipboard.clear` | Action | `receipt` | off / off / off / local |
| `system.clock` | Root | `object` | mesh / mesh / off / off |
| `system.clock.utc` | Read | `datetime` | mesh / mesh / off / off |
| `system.clock.local` | Read | `datetime` | mesh / mesh / off / off |
| `system.clock.timezone` | Control | `timezone` | mesh / mesh / local / off |
| `system.clock.ntp` | Root | `object` | mesh / mesh / off / off |
| `system.clock.ntp.synced` | Read | `bool` | mesh / mesh / off / off |
| `system.clock.ntp.server` | Read | `string` | mesh / mesh / off / off |
| `system.clock.sync` | Action | `receipt` | off / off / off / local |

## Meta

| Canonical path | Shape | Value | Read / stream / write / run |
| --- | --- | --- | --- |
| `system.capability` | Root | `object` | mesh / mesh / off / off |
| `system.capability.inventory` | Inventory | `NamespaceCapabilityRow` | mesh / mesh / off / off |
| `system.capability.transitions` | Stream | `CapabilityTransition` | off / mesh / off / off |
| `system.condition` | Root | `object` | mesh / mesh / off / off |
| `system.condition.inventory` | Inventory | `Condition` | mesh / mesh / off / off |
| `system.metric` | Root | `object` | mesh / mesh / off / off |
| `system.metric.inventory` | Inventory | `MetricSample` | mesh / mesh / off / off |
| `system.diagnostics` | Table | `DiagnosticReading` | mesh / mesh / off / off |
| `system.events` | Stream | `stream<SystemEventRecord>` | off / mesh / off / off |
