//! Function-oriented namespace registry. Provider identities also identify the
//! original policy grants. A binding never grants access on its own.
use crate::NamespacePath;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Root,
    Inventory,
    Table,
    Action,
    Stream,
    Control,
    Read,
}
use Shape::*;

#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub path: &'static str,
    pub shape: Shape,
    pub value: &'static str,
    pub provider: &'static str,
    pub summary: &'static str,
}
const fn node(
    path: &'static str,
    shape: Shape,
    value: &'static str,
    provider: &'static str,
    summary: &'static str,
) -> Node {
    Node {
        path,
        shape,
        value,
        provider,
        summary,
    }
}

#[rustfmt::skip]
pub static NODES:&[Node]=&[
    node("system.host", Root, "ThisRollup", "system.telemetry.this", "Host facts, coverage, totals, exposure, health and findings. A leading this stays a scope."),
    node("system.host.name", Control, "string", "system.name", "Host label with existing privilege and reboot semantics."),
    node("system.host.uptime", Read, "seconds", "system.telemetry.this", "Kernel uptime. Keep login and daemon clocks distinct."),
    node("system.host.card", Root, "MachineCard", "system.telemetry.card", "Current host’s compact discovery projection."),
    node("system.host.audit", Root, "DoctorReport", "system.telemetry.doctor", "Preserve finding IDs, severities, evidence and recommendations."),
    node("system.peer", Root, "object", "system.telemetry.lan", "Observer's discovery status and counts. Discovery can include the observer."),
    node("system.peer.inventory", Inventory, "MachineCard", "system.telemetry.lan", "Discovered cards with trust, provenance, capability and route evidence. A label alone cannot authenticate a peer."),
    node("system.capability", Root, "object", "system.telemetry.capabilities", "Catalog revision and coverage for this caller."),
    node("system.capability.inventory", Inventory, "NamespaceCapabilityRow", "system.telemetry.capabilities", "Key by canonical namespace. Distinguish implementation, hardware, session, permission and setup."),
    node("system.capability.transitions", Stream, "CapabilityTransition", "system.telemetry.capabilities", "Watch changes in authorized resource evidence, setup, power and condition states. One baseline per subscription."),
    node("system.condition", Root, "object", "system.conditions", "Counts by assessed severity and evidence coverage."),
    node("system.condition.inventory", Inventory, "Condition", "system.conditions", "Key by stable condition ID. condition[thermal.pressure] selects one row."),
    node("system.metric", Root, "object", "system.telemetry.metrics", "Coverage of available metric families."),
    node("system.metric.inventory", Inventory, "MetricSample", "system.telemetry.metrics", "Key by metric ID, e.g. metric[cpu.total]. Keep unit, utilization ratio and pressure."),
    node("system.diagnostics", Table, "DiagnosticReading", "system.diagnostics", "Combined diagnostic view over observed sensors, drive health, energy and video profiles. No implied key."),
    node("system.events", Stream, "SystemEventRecord", "system.events", "Authorized OS changes. Category, target and event are data. No watch side effect on a host read."),
    node("system.compute.cpu", Root, "object", "system.telemetry.this", "Brand, physical cores, logical CPUs and measured utilization. Existing cpu accepts the entire metrics domain."),
    node("system.compute.cpu.usage", Read, "ratio", "system.telemetry.this", "Host sample. Keep the observing interval in details."),
    node("system.compute.gpu", Root, "object", "system.telemetry.devices", "Count and primary identity when known. Keep heterogeneous device budgets separate."),
    node("system.compute.gpu.inventory", Inventory, "DeviceRecord", "system.telemetry.devices", "Typed subset keyed by device ID. Do not assume a stable join to a memory pool."),
    node("system.compute.memory", Root, "object", "system.telemetry.memory", "Report DRAM and VRAM separately, with evidence for each."),
    node("system.compute.memory.inventory", Inventory, "MemoryPool", "system.telemetry.memory", "Per pool. Preserve DRAM vs VRAM, measurement kind, capacity-only and OS budget semantics."),
    node("system.device", Root, "object", "system.telemetry.devices", "Hardware discovery summary by class and coverage."),
    node("system.device.inventory", Inventory, "DeviceRecord", "system.telemetry.devices", "Hardware topology including bus, ports, parent, binding state, driver service and observed exports."),
    node("system.device/k.exports", Table, "DeviceExport", "system.telemetry.devices", "Preserve existential having exports and target references."),
    node("system.storage", Root, "object", "system.telemetry.storage", "Volume totals with existing deduplication. Physical drive count is a separate fact."),
    node("system.storage.volume", Root, "object", "system.telemetry.storage", "Mounted volume coverage. **volume** always means storage."),
    node("system.storage.volume.inventory", Inventory, "StorageVolume", "system.telemetry.storage", "Volume ID, filesystem, capacity, snapshot capability and provenance."),
    node("system.storage.drive.health", Table, "DiagnosticReading", "system.diagnostics", "Only observed drive-health facts. Never invent drive identities from volume labels."),
    node("system.compute.gpu.acceleration", Table, "DiagnosticReading", "system.diagnostics", "Driver-advertised profiles. Availability of a profile alone cannot prove an encoder works."),
    node("system.network.socket", Root, "object", "system.telemetry.sockets", "Listener and wildcard counts."),
    node("system.network.socket.inventory", Inventory, "SocketBinding", "system.telemetry.sockets", "Binding ID, owner, protocol, endpoint and exposure. Encode native IDs containing punctuation losslessly."),
    node("system.process", Root, "object", "system.telemetry.processes", "Current count. PID lifetime is bounded by the observation."),
    node("system.process.inventory", Inventory, "ProcessRecord", "system.telemetry.processes", "PID, parent, status and working set. Keep PID reuse visible."),
    node("system.service", Root, "object", "system.telemetry.services", "Running and total counts. No implicit default service."),
    node("system.service.inventory", Inventory, "ServiceRecord", "system.telemetry.services", "Service IDs, state, configuration, exposure and dependency evidence."),
    node("system.service/k.dependencies", Table, "ServiceDependency", "system.telemetry.services", "Retain having dependencies. Direct dependency edges differ from the transitive impact returned by explain."),
    node("system.service/k.start", Action, "receipt", "system.services", "Explicit target."),
    node("system.service/k.stop", Action, "receipt", "system.services", "Explicit target."),
    node("system.service/k.restart", Action, "receipt", "system.services", "Preserve dry-run, impact and receipt."),
    node("system.service/k.enable", Action, "receipt", "system.services", "Change startup configuration."),
    node("system.service/k.disable", Action, "receipt", "system.services", "Change startup configuration."),
    node("system.audio", Root, "object", "system.audio", "Summary by direction. Restrict each child independently."),
    node("system.audio.inventory", Inventory, "AudioDeviceRecord", "system.audio.devices", "Union of authorized directional inventories. Qualify IDs by direction. Report partial coverage where allowed."),
    node("system.audio.playback", Root, "object", "system.audio.devices.playback", "Default output summary, inventory and coverage."),
    node("system.audio.playback.supported", Read, "bool", "system.audio.devices.playback", "Platform support for this role."),
    node("system.audio.playback.present", Read, "bool", "system.audio.devices.playback", "Positive endpoint presence in this direction."),
    node("system.audio.playback.available", Read, "bool", "system.audio.devices.playback", "A usable endpoint in the current session."),
    node("system.audio.playback.active", Read, "bool", "system.audio.devices.playback", "Observed session activity. Both where measurable."),
    node("system.audio.playback.count", Read, "integer", "system.audio.devices.playback", "Complete endpoint total in this direction."),
    node("system.audio.playback.inventory", Inventory, "AudioDeviceRecord", "system.audio.devices.playback", "Output endpoints only."),
    node("system.audio.playback.default", Control, "ref", "system.audio.device.playback", "Validated playback ID."),
    node("system.audio.playback.volume", Control, "ratio", "system.audio.volume", "Follow selected output."),
    node("system.audio.playback.muted", Control, "bool", "system.audio.muted", "Follow selected output."),
    node("system.audio.playback.spectrum", Stream, "AudioSpectrumFrame", "system.audio.spectrum", "FFT bands, energy, beat and channel options."),
    node("system.audio.playback.samples", Stream, "audio samples", "system.audio.spectrum", "PCM source for WAV or composition. Authorize separately from spectrum."),
    node("system.audio.recording", Root, "object", "system.audio.devices.recording", "Default input summary, inventory and coverage. Includes virtual inputs."),
    node("system.audio.recording.supported", Read, "bool", "system.audio.devices.recording", "Platform support for this role."),
    node("system.audio.recording.present", Read, "bool", "system.audio.devices.recording", "Positive endpoint presence in this direction."),
    node("system.audio.recording.available", Read, "bool", "system.audio.devices.recording", "A usable endpoint in the current session."),
    node("system.audio.recording.active", Read, "bool", "system.audio.devices.recording", "Observed session activity. Both where measurable."),
    node("system.audio.recording.count", Read, "integer", "system.audio.devices.recording", "Complete endpoint total in this direction."),
    node("system.audio.recording.inventory", Inventory, "AudioDeviceRecord", "system.audio.devices.recording", "Recording endpoints only."),
    node("system.audio.recording.default", Control, "ref", "system.audio.device.recording", "Validated recording ID."),
    node("system.audio.recording.volume", Control, "ratio", "system.audio.devices.recording", "Follow selected input."),
    node("system.audio.recording.muted", Control, "bool", "system.audio.devices.recording", "Follow selected input."),
    node("system.audio.recording.spectrum", Stream, "AudioSpectrumFrame", "system.audio.devices.recording", "Preserve microphone policy for every spelling."),
    node("system.audio.recording.samples", Stream, "audio samples", "system.audio.devices.recording", "Local by default."),
    node("system.display", Root, "object", "system.display", "Display summary with primary identity, dimensions and count."),
    node("system.display.inventory", Inventory, "DisplayMonitorRecord", "system.display.monitors", "Monitor geometry, refresh, scaling and primary status."),
    node("system.display.primary", Read, "Ref", "system.display.monitors", "Explicit primary monitor. No first-row fallback."),
    node("system.display.width", Read, "pixels", "system.display.monitors", "Primary width in pixels."),
    node("system.display.height", Read, "pixels", "system.display.monitors", "Primary height in pixels."),
    node("system.display.capture", Read, "Image", "system.display.capture", "Primary or explicit monitor, width, color mode, compression and cadence."),
    node("system.display.preview", Read, "Image", "system.display.preview", "Documented color-thumbnail preset. Preserve its distinct policy check."),
    node("system.display.virtual", Root, "object", "system.display.virtual", "Virtual display availability and backend readiness. Status does not activate a display."),
    node("system.console", Root, "object", "system.console", "Active virtual terminal metadata only."),
    node("system.console.inventory", Inventory, "ConsoleVtRecord", "system.console.vts", "Virtual terminals, geometry, active flag and readability."),
    node("system.console.screen", Read, "ConsoleScreen", "system.console", "Authorized active or selected terminal content with incremental updates."),
    node("system.appearance", Root, "object", "system.appearance", "Session theme, background and foreground."),
    node("system.appearance.theme", Control, "enum", "system.appearance.theme", "Session theme preference."),
    node("system.appearance.background.image", Control, "path", "system.appearance.background.image", "Image path and fit option."),
    node("system.appearance.background.color", Control, "color", "system.appearance.background.color", "Solid background color."),
    node("system.appearance.foreground.color", Control, "color", "system.appearance.foreground.color", "Platform foreground or accent role, qualified in details."),
    node("system.clipboard", Root, "object", "system.clipboard", "Protected clipboard status. Reading the parent does not fetch a payload."),
    node("system.clipboard.content", Control, "blob", "system.clipboard", "Explicit MIME payload with negotiated format. Stream disabled by default."),
    node("system.clipboard.formats", Table, "ClipboardMimeEntry", "system.clipboard.mime", "Offered MIME types. Each format represents the same clipboard contents."),
    node("system.clipboard.clear", Action, "receipt", "system.clipboard.clear", "Explicit clear operation."),
    node("system.clock", Root, "object", "system.clock", "Wall-clock summary."),
    node("system.clock.utc", Read, "datetime", "system.clock.utc", "UTC timestamp."),
    node("system.clock.local", Read, "datetime", "system.clock.local", "Timestamp including local offset."),
    node("system.clock.timezone", Control, "timezone", "system.clock.timezone", "Provider-recognized time zone identifier."),
    node("system.clock.ntp", Root, "object", "system.clock.ntp", "Synchronization status and server."),
    node("system.clock.ntp.synced", Read, "bool", "system.clock.ntp.synced", "Observed synchronization status."),
    node("system.clock.ntp.server", Read, "string", "system.clock.ntp.server", "Mark active versus configured peer in details."),
    node("system.clock.sync", Action, "receipt", "system.clock.sync", "Resynchronize, optionally with the supplied server."),
    node("system.session", Root, "object", "system.session", "Interactive sessions, primary user, lock state, active count and start time."),
    node("system.session.inventory", Inventory, "SessionEntry", "system.session", "Key by session ID. Preserve seat, type and remote status."),
    node("system.session.uptime", Read, "seconds", "system.session.uptime", "Primary session duration. Additional fields move to the summary."),
    node("system.session.locked", Read, "bool", "system.session", "Primary session lock state."),
    node("system.session.lock", Action, "receipt", "system.session.lock", "Active graphical session only. No inferred ability to lock arbitrary sessions."),
    node("system.substrate", Root, "object", "system.substrate", "Daemon version, process, start time, supervisor, elevation and restart capability. Protect user and path fields."),
    node("system.substrate.uptime", Read, "seconds", "system.substrate.uptime", "Current daemon lifetime. Other fields remain on the parent."),
    node("system.substrate.restart", Action, "receipt", "system.substrate.restart", "Native supervisor and receipt semantics."),
    node("system.power", Root, "object", "system.power", "Unified summary of status, plan, supply, sleep, battery and pending operations. Preserve a queryable projection."),
    node("system.power.source", Read, "enum", "system.power.telemetry", "External, battery or mixed. Unknown when unresolved. Protect draining loads even when an adapter is online."),
    node("system.power.external.online", Read, "bool", "system.power.telemetry", "External supply reported online. Keep physical connection separate if observable."),
    node("system.power.plan", Read, "string", "system.power.telemetry", "Selected OS power plan."),
    node("system.power.governor", Read, "string", "system.power.telemetry", "Report governor only when identifiable."),
    node("system.power.sleep.states", Read, "set", "system.power.telemetry", "Advertised sleep modes with documented OS mapping."),
    node("system.power.sleep.supported", Read, "bool", "system.power.telemetry", "OS support for suspend."),
    node("system.power.sleep.available", Read, "bool", "system.power.telemetry", "Current suspend availability. Use readiness for inhibitor assessment."),
    node("system.power.hibernate.available", Read, "bool", "system.power.telemetry", "Observation only. No new hibernate action."),
    node("system.power.inhibitors", Table, "PowerInhibitor", "system.power.inhibitors", "Scope, effect and holder class. Do not expose unfiltered application reasons."),
    node("system.power.history", Table, "PowerEvent", "system.power.history", "Ordered evidence of boots and endings. A missing record cannot establish a crash."),
    node("system.power.coverage", Table, "PowerCoverage", "system.power.coverage", "Per-feature coverage view backed by the same evidence as details."),
    node("system.power.readiness", Root, "PowerReadiness", "system.power.readiness", "Retain sleep, wake, workload, history and evidence columns as a queryable summary."),
    node("system.power.reboot_required", Read, "bool", "system.power.reboot_required", "Scalar. Reasons move to the adjacent property and details."),
    node("system.power.reboot_reasons", Read, "string list", "system.power.reboot_required", "Known reasons, with observed coverage."),
    node("system.power.pending", Read, "PendingPowerAction", "system.power.telemetry", "The scheduled transition, origin and timing."),
    node("system.power.wake_on_lan", Root, "object", "system.power.wol", "Readiness and qualifying interface count."),
    node("system.power.wake_on_lan.inventory", Inventory, "WolNicInfo", "system.power.wol", "Key by interface within this host. Protect addressing details."),
    node("system.power.wake_on_lan.cache", Table, "WolCacheEntry", "system.power.wol.cache", "Last-seen targets, age and origin. Never authority for peer trust."),
    node("system.power.reboot", Action, "receipt", "system.power.reboot", "Schedule a host reboot. Preserve delay and cancellation."),
    node("system.power.shutdown", Action, "receipt", "system.power.shutdown", "Schedule shutdown."),
    node("system.power.suspend", Action, "receipt", "system.power.suspend", "Suspend action. sleep is the proposed observation branch."),
    node("system.power.cancel", Action, "receipt", "system.power.cancel", "Cancel a pending power action."),
    node("system.power.wake", Action, "receipt", "system.power.wake", "Send a Wake-on-LAN packet to an explicit or resolved target."),
    node("system.thermal", Root, "object", "system.power.thermal", "Temperature coverage and pressure summary across CPU, GPU and zones."),
    node("system.thermal.readings", Table, "ThermalReading", "system.power.thermal", "Temperature, limits, headroom, throttling and component. Sensor labels need not be unique."),
    node("system.thermal.pressure", Read, "enum", "system.conditions", "Project the same assessment used by readiness and suitability."),
    node("system.power.battery", Root, "object", "system.power.batteries", "Summary with inventory coverage, including hosts with no readable packs."),
    node("system.power.battery.inventory", Inventory, "BatteryReading", "system.power.batteries", "Observed system packs only. Exclude peripheral batteries and UPS devices. Use opaque IDs scoped to the observation."),
    node("system.power.battery.supported", Read, "bool", "system.power.batteries", "Hardware capability with independent evidence."),
    node("system.power.battery.present", Read, "bool", "system.power.batteries", "Any confirmed pack establishes presence. Absence requires a current complete negative."),
    node("system.power.battery.count", Read, "integer", "system.power.batteries", "Confirmed installed total. Observed lower bounds belong in details."),
    node("system.power.battery.state", Read, "enum", "system.power.batteries", "Charging, discharging, full, idle or mixed. Unknown when evidence is insufficient."),
    node("system.power.battery.charge", Read, "percent", "system.power.batteries", "Aggregate usable energy divided by current full energy × 100."),
    node("system.power.battery.capacity", Read, "Wh", "system.power.batteries", "Usable capacity at full charge, summed over a complete set."),
    node("system.power.battery.design_capacity", Read, "Wh", "system.power.batteries", "Rated design capacity. Sum compatible packs."),
    node("system.power.battery.energy", Read, "Wh", "system.power.batteries", "Energy currently stored. Sum compatible packs."),
    node("system.power.battery.health", Read, "percent", "system.power.batteries", "Total full divided by total design capacity × 100."),
    node("system.power.battery.draw", Read, "W", "system.power.batteries", "Publish the sign convention and flow direction before migration. Suppress ambiguous mixed rates."),
    node("system.power.battery.voltage", Read, "V", "system.power.batteries", "Unique pack only at root."),
    node("system.power.battery.temperature", Read, "°C", "system.power.batteries", "Highest temperature with complete coverage. Identify partial observations separately."),
    node("system.power.battery.cycles", Read, "integer", "system.power.batteries", "Unique pack only at root."),
    node("system.power.battery.runtime", Read, "seconds", "system.power.batteries", "Estimated time to depletion, converted from minutes. No sum of individual durations."),
    node("system.power.battery.time_to_full", Read, "seconds", "system.power.batteries", "Estimated time to full charge. Require applicable flow."),
    node("system.power.battery.critical", Read, "bool", "system.power.batteries", "Preserve positive OS or pack evidence. A negative requires adequate coverage."),
    node("system.package", Root, "object", "system.packages", "Installed package summary by provider and coverage."),
    node("system.package.inventory", Inventory, "PackageRecord", "system.packages", "Use an unambiguous host-scoped ID across managers, architectures and origins."),
    node("system.package.updates", Table, "PackageRecord", "system.packages.updates", "Pending package versions. A check never initiates an upgrade."),
    node("system.package.manager", Root, "object", "system.packages.managers", "Provider capabilities and active selection, where known."),
    node("system.package.manager.inventory", Inventory, "PackageManagerInfo", "system.packages.managers", "Detected managers keyed by provider name, with supported operations."),
    node("system.package.suggestion", Root, "object", "system.packages.suggestions", "Optional enhancements relevant to the current machine."),
    node("system.package.suggestion.inventory", Inventory, "PackageSuggestion", "system.packages.suggestions", "Feature IDs with evidence, benefit, provider and installability."),
    node("system.package.suggestion.install", Action, "receipt", "system.packages.suggestions.install", "Resolve feature IDs again on the target. Preserve the explicit action's all-installable behavior when no IDs are supplied."),
    node("system.package.refresh", Action, "receipt", "system.packages.refresh", "Refresh metadata."),
    node("system.package.upgrade", Action, "receipt", "system.packages.upgrade", "Upgrade packages through the host provider."),
    node("system.package.install", Action, "receipt", "system.packages.install", "Named package through native manager."),
    node("system.package.remove", Action, "receipt", "system.packages.remove", "Remove named package with native safeguards."),
    node("system.update", Root, "SystemUpdateStatus", "system.update", "Whole-system status, tracks, software, security, firmware, reboot evidence and active job."),
    node("system.update.check", Action, "receipt", "system.update.check", "Explicit check, including firmware where supported."),
    node("system.update.apply", Action, "receipt", "system.update.run", "Start an asynchronous scoped job. Preserve scope and reboot options and job receipts."),
];

pub fn lookup(canonical: &str) -> Option<&'static Node> {
    NODES.iter().find(|n| n.path == canonical)
}

/// A selector is data, never a namespace suffix.
pub fn resolve(path: &NamespacePath) -> Option<&'static Node> {
    let Some(root) = path.collection.as_deref() else {
        return lookup(&path.canonical);
    };
    let Some(m) = path.member.as_deref() else {
        return lookup(&format!("{root}.inventory"));
    };
    if let Some(n) = lookup(&format!("{root}/k.{m}")) {
        return Some(n);
    }
    let addressable = match root {
        "system.audio.recording" | "system.audio.playback" => {
            matches!(m, "active" | "volume" | "muted" | "samples" | "spectrum")
        }
        "system.power.battery" => !matches!(m, "inventory" | "supported" | "count"),
        "system.session" => matches!(m, "uptime" | "locked"),
        "system.display" => matches!(m, "width" | "height" | "capture" | "preview"),
        "system.console" => m == "screen",
        _ => false,
    };
    addressable
        .then(|| lookup(&format!("{root}.{m}")))
        .flatten()
}

#[test]
fn catalog_matches_reviewed_paths() {
    let doc = include_str!("../../../docs/namespaces/MANIFEST.md");
    let rows: Vec<_> = doc
        .lines()
        .filter_map(|l| l.strip_prefix("| `system."))
        .map(|s| s.split('`').next().unwrap())
        .collect();
    assert_eq!(rows.len(), NODES.len());
    let mut names = std::collections::HashSet::new();
    for node in NODES {
        assert!(names.insert(node.path));
        assert!(
            rows.contains(&&node.path["system.".len()..]),
            "{}",
            node.path
        );
        let path = NamespacePath::parse(node.path).unwrap();
        assert_eq!(resolve(&path).unwrap().path, node.path);
    }
}
