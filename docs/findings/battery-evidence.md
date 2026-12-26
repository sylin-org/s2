# Battery support, installed packs and usable reserve

23 December 2026 · Read-only adapter investigation · Proposed contract

**An empty list of battery readings describes the adapter's output. It cannot answer whether a machine accepts a battery, has one installed or can survive a power cut.** Two Debian systems returned identical S² battery answers despite opposite physical configurations.

## Two machines, one misleading answer

The operator confirmed the hardware configurations. The other observations below came from the running machines. The inspection covered S² locally and through verified peers, Linux power supplies and ACPI devices, driver binding, SMBIOS, three kernel boot logs per machine, and static inspection of the relevant firmware tables. No unplug, pack swap, reboot, driver rebind, bus scan or discharge test was performed.

| Evidence | A · Mobile desktop | B · Removable-battery notebook |
| --- | --- | --- |
| Operator observation | Battery installed | Battery removed, running on the adapter |
| OS | Debian 13, Linux 6.12, x86-64 | Debian 12, Linux 6.1, i686 |
| OS power supply class | One online mains supply, no system pack | One online mains supply, no system pack |
| ACPI battery definitions | Three paths, statuses 0, 31 and 31, repeated firmware UID | One path, status 15 |
| ACPI battery driver | Loaded, no bound battery | Loaded and bound to the battery device |
| Each of the last three boots | Five errors evaluating a battery status method, no battery-slot report | One explicit empty-slot report, no battery status error observed |
| SMBIOS portable battery | Lithium-ion descriptor, zero design capacity | No portable-battery record returned |
| Current S² | External, absent, count 0, reserve inapplicable | External, absent, count 0, reserve inapplicable |
| Light two-hour build | Held by repeated unclean sessions | Recommended locally |
| What S² can responsibly conclude from machine evidence | Battery support indicated, presence unresolved, no usable telemetry | Battery support established, empty slot, no installed pack |

The same chassis type was reported on both. Neither a chassis label nor the absence of a portable-battery descriptor settles the question. An installed pack can also be disconnected, depleted or failed. No observation established usable off-mains runtime on either host.

### A · Why the positive firmware flags are weak evidence

The battery status method on the fourth I²C controller attempts controller access before its board and OS checks. Its early boot evaluations repeatedly aborted because the GenericSerialBus region had no handler. The controller had a driver by the later inspection. An independent battery path on the seventh controller references the first controller, whose ACPI device reported disabled. Two paths can return the same present mask based on configuration branches. Neither was bound to the Linux battery driver. The firmware power-source helper also contains a fallback that returns AC online when it cannot get a usable response.

**Finding** · The OS exposes no current system pack object. The boot error, later status values and missing binding are consistent with a firmware or enumeration problem. They do not isolate its cause, establish two batteries or prove the physical pack is healthy. The installed pack is operator-confirmed. Keep that provenance separate from automatic detection.

The investigation used the exported ACPI status files before inspecting the firmware. Linux [evaluates the status method on a sysfs read](https://github.com/torvalds/linux/blob/v6.12/drivers/acpi/device_sysfs.c#L473-L485). In this firmware the method includes controller writes. No explicit controller write was requested and its effects were not measured. **Do not add these status reads to routine polling.** Static inspection is sufficient to recognize this risk. The Linux [status evaluation](https://github.com/torvalds/linux/blob/v6.12/drivers/acpi/bus.c#L88-L105) and [device enumeration](https://github.com/torvalds/linux/blob/v6.12/drivers/acpi/scan.c#L2132-L2153) paths distinguish dependencies from evaluation success. A later successful status read cannot demonstrate successful registration at boot.

### B · A real slot can be empty

The notebook firmware reads an embedded-controller presence flag and returns 0x1F with a pack or 0x0F without one. Status 15 is 0x0F. This agrees with the bound driver, all three explicit empty-slot messages and the operator. The [ACPI battery model](https://uefi.org/specs/ACPI/6.6/10_Power_Source_and_Power_Meter_Devices.html) separates the device from the inserted pack. Bit 4 of [the status mask](https://uefi.org/specs/ACPI/6.6/06_Device_Configuration.html) applies to a control-method battery. The [Linux 6.1 driver](https://github.com/torvalds/linux/blob/v6.1/drivers/acpi/battery.c#L900-L919) removes the power-supply object on an empty result. This explains the missing pack in the ordinary inventory.

**Finding** · at inspection time the notebook had an empty bay. A boot message alone goes stale after hot insertion. If routine, unprivileged probes cannot establish current occupancy, report an unknown current state and an optional last-known observation. The notebook remains battery-capable.

## Where S² loses information

1. [Linux inventory](../../crates/s2-adapter-linux/src/telemetry.rs) omits entries with `present=0` and device-scoped batteries, then sets presence and count from the remaining vector. It can turn a readable directory containing only a mains supply into a confident negative. A battery object with no `present` attribute can also be counted without explicit presence evidence.
2. [Shared pack aggregation](../../crates/s2-engine/src/battery.rs) assumes returned rows represent all packs. A partial inventory can overstate confidence in total energy, charge and runtime. A charging or discharging state can fill an otherwise missing supply field.
3. [Power coverage](../../crates/s2-engine/src/readiness.rs) marks all dependent fields inapplicable after a negative. [Conditions](../../crates/s2-engine/src/conditions.rs) emits a high-confidence inapplicable reserve. The original uncertainty is lost by then.
4. [Timed placement](../../crates/s2-spec/src/workload.rs) accepts external supply **or** a negative battery flag as no known battery limit. A false negative can therefore affect placement when supply is unknown. In this sample both machines separately reported external power. The observed hold on A came from continuity, not from this bug.

## Proposed public contract

Keep common questions in one host row under `power.telemetry`. Keep `power.batteries` for actual observed system packs. A slot with no pack must never appear as a zero-percent pack.

| Question | Proposed field | Values and rules |
| --- | --- | --- |
| Can this system use a battery? | `battery_support` | `supported`, `unsupported`, `unknown`. Unsupported needs affirmative platform evidence. |
| Is a system pack installed? | `battery_presence` | `present`, `absent`, `unknown`. Report conflicts as unknown with a reason. |
| How many? | `battery_count`, `battery_observed_count` | Nullable total and independent count of positively observed packs. Zero total requires established absence. A lower bound is not a total. |
| Can we measure it? | `battery_telemetry` | `available`, `partial`, `unavailable`, `inapplicable`. Use per-field coverage for missing watts, health or estimates. |
| Is an adapter online? | `external_power_online` | Nullable boolean for the OS signal. Preserve what was reported even when the battery drains. |
| What is the pack doing? | `battery_state` | Charging, discharging, full, idle, mixed or unknown. Null if inapplicable. |
| What is supporting the load? | `source` | External, battery, mixed or unknown. An online adapter alone does not exclude battery contribution. |
| How much usable time remains? | `time_remaining_minutes` | Optional, with estimate origin, observation age and limits. No default zero, no implied guarantee. |

Keep the existing nullable `battery_present` as a projection of the same presence fact while it remains part of the public contract. Its only valid mappings are present → true, absent → false, unknown → null. Avoid independent flags that can disagree. Carry evidence state per fact. A known supply does not raise confidence in pack presence.

### What the user should see

| View | A · Automatic evidence only | B · With current empty-slot evidence |
| --- | --- | --- |
| Default summary | External power reported · Battery status unreadable | External power reported · Battery bay empty |
| `battery_support` | supported | supported |
| `battery_presence` | unknown | absent |
| `battery_count` / `battery_observed_count` | null / 0 | 0 / 0 |
| `battery_telemetry` | unavailable | inapplicable |
| `battery.reserve` | unknown | inapplicable |
| Can run through loss of mains? | Unverified | No reserve from a system battery |

If the product later accepts operator attestations, A can additionally show **Installed · operator-confirmed · charge unavailable**. Store scope, source and timestamp. Never import this lab knowledge as a host-name or model-name exception. An attestation cannot establish charge, health or continuity.

**Query ergonomics.** Add one condition, `battery.presence`, to explain the result. Keep `power.supply` and `battery.reserve` independent. In `--details`, report source, confidence, observation time, stable reason and a plain-language limitation. Good reason codes include `slot_empty`, `no_pack_enumerated`, `provider_unbound`, `permission_denied`, `conflicting_evidence` and `stale_observation`. Avoid exposing serial numbers, firmware paths, kernel logs or device identifiers over the mesh.

### Proposed LinqR queries

```sh
s2 lan/all power.telemetry select battery_support,battery_presence,battery_telemetry,source
s2 lan/all power.telemetry where battery_support=supported and battery_presence=absent
s2 lan/all power.telemetry where battery_telemetry=unavailable
s2 conditions/battery.presence --details
s2 watch conditions where domain=battery select id,state,severity
```

## Adapter and decision rules

- **Linux.** Prefer the [power-supply class](https://docs.kernel.org/power/power_supply_class.html). Retain explicit empty slots as evidence before filtering. Exclude peripheral packs and keep UPS evidence separate. Use passive ACPI topology, driver links and optional firmware descriptors for support hints. A bound provider with no pack can support a qualified empty inference where the driver contract is known. Missing attributes, a failed enumeration or a driver race reduce confidence. Avoid mandatory packages, kernel-log scans, AML execution and raw bus access on the query path.
- **Windows.** Keep [system power status](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-system_power_status) separate from [battery class enumeration](https://learn.microsoft.com/en-us/windows/win32/power/enumerating-battery-devices). The unknown flag is distinct from no system battery. A missing or changed [battery tag](https://learn.microsoft.com/en-us/windows/win32/power/ioctl-battery-query-tag) can invalidate a reading. Distinguish removal from query failure. Preserve aggregate evidence when the per-pack probe fails.
- **FreeBSD.** [The ACPI battery implementation](https://github.com/freebsd/freebsd-src/blob/releng/15.0/sys/dev/acpica/acpi_battery.c#L76-L83) counts registered battery devices. Do not use this count as the number of installed packs. Check per-unit presence and measurement validity. A missing sysctl is unknown. The current adapter's summary and per-slot paths need a shared treatment of absent or inaccessible slots.
- **All platforms.** Acquire once per request. Keep partial successes, do not double-count alternative providers and never aggregate independent runtimes. Invalidate on pack changes, suspend or resume, or a stale reading. If measurement fails midway, do not silently reuse an old pack's charge. Never mix relative capacities with Wh. Keep sampling demand-driven and honor the strictest contributing read policy.
- **Placement.** An external-power job may run without a battery. Keep the existing continuity hold independent. When draining, require a fresh runtime estimate with margin for timed work. When supply and presence are both unresolved, leave timed fit unconfirmed. Avoid turning incomplete inventory into a fleet-wide hold. An optional future requirement for surviving loss of mains needs its own affirmative reserve evidence. A full battery icon or an online adapter cannot satisfy that requirement by itself.

## Acceptance cases for the next change

| Input | Required outcome |
| --- | --- |
| A, mains only, conflicting firmware paths, no battery driver binding | Supported, occupancy unknown, telemetry unavailable. No inferred count or runtime. |
| B, bound driver, current empty indication | Supported, absent, zero installed, reserve inapplicable. |
| Mains only, no independent battery evidence | Support and occupancy unknown. External supply remains visible. |
| Explicit present pack, charge unreadable | Present, measurement unavailable, no 0% reading. |
| One measured pack and one unreadable slot | At least one present. Total and aggregate estimates stay unknown unless independently reported. |
| Mouse or headset battery only | No system pack inferred. |
| Adapter online while charge falls under load | Preserve both signals. Apply discharge safeguards. |
| Pack removed between inventory and status | Invalidate the old sample and retry once within the request budget. |
| Battery state previously known, provider disappears | Unknown or stale with age. No fabricated removal event. |
| No supply evidence and no authoritative absence | Timed suitability cannot claim unlimited power. |
| Discharge estimate equal to requested duration | Insufficient margin. Existing critical-charge protection still applies. |
| Only a historical empty-slot boot record survives | Historical absence, current occupancy unknown. |

**Implementation order.** Replace the adapter's lossy vector boundary with a typed inventory containing support, occupancy, completeness, measurements and provenance. Derive telemetry, coverage, conditions, readiness and suitability from that inventory. Add synthetic fixtures for the matrix above, then compare against both hardware cases. Treat restoration of the mobile desktop's driver as a separate investigation. First establish why enumeration failed and whether a supported kernel or firmware revision changes binding. Reserve reboot, power removal, battery insertion and driver changes for a separate authorized test.

