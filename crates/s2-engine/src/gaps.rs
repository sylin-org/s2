//! Advisory only. Codes describe evidence boundaries, never authorization or repair instructions.
use s2_spec::{
    CapabilityGap, NamespaceDescriptor, ObservationEvidence, PackageSuggestion, PowerTelemetry,
};

fn gap(code: &str, why: impl Into<String>, next: &str) -> Option<Box<CapabilityGap>> {
    Some(Box::new(CapabilityGap {
        code: code.into(),
        explanation: why.into(),
        remediation: (!next.is_empty()).then(|| next.into()),
    }))
}

pub(super) fn declaration(
    d: &NamespaceDescriptor,
    e: &mut ObservationEvidence,
    setup: Option<s2_spec::SetupItemStatus>,
) {
    e.gap = if !d.availability.caller_permitted {
        gap(
            "policy",
            "This caller cannot use the resource under the current policy.",
            "",
        )
    } else if !d.availability.implemented {
        gap(
            "provider",
            d.availability.unavailable_reason.as_deref().unwrap_or("The active adapter has no provider for this resource. Physical hardware may still exist."),
            if d.availability.setup_item_id.as_deref() == Some("media.ffmpeg") {
                "Preview s2 setup media --enable media-codecs and check the required input."
            } else { "Review s2 capabilities on the target for supported alternatives." },
        )
    } else if d.availability.session_available == Some(false) {
        gap(
            "session",
            "The provider cannot reach a compatible interactive session.",
            "Check the signed-in desktop session and its native service, then refresh.",
        )
    } else if d.availability.hardware_present == Some(false) {
        gap(
            "hardware",
            "The provider reports no matching hardware.",
            "If a device is expected, check its connection and OS inventory.",
        )
    } else if matches!(
        setup,
        Some(
            s2_spec::SetupItemStatus::action_needed | s2_spec::SetupItemStatus::manual_declarative
        )
    ) && let Some(id) = &d.availability.setup_item_id
    {
        gap(
            "setup",
            format!("The host reports an unmet setup prerequisite ({id})."),
            "Review the matching item in s2 setup --check before deciding whether to configure it.",
        )
    } else {
        None
    };
}

pub(super) fn explain(path: &str, e: &mut ObservationEvidence, power: Option<&PowerTelemetry>) {
    let basis = e.basis.as_str();
    if e.gap.is_some() {
        return;
    }
    let battery = path == "system.power.battery" || path.starts_with("system.power.battery.");
    e.gap = match basis {
        "firmware_only" if power.is_some_and(|t| t.battery_bound_drivers == Some(0)) => {
            let count = power
                .and_then(|t| t.battery_firmware_nodes)
                .unwrap_or_default();
            gap(
                "driver_unbound",
                format!(
                    "Firmware battery definitions: {count}. None has a bound battery driver. Support remains unknown."
                ),
                "If a battery is expected, review kernel ACPI messages and the device maker’s firmware guidance. No package fix is established.",
            )
        }
        "firmware_only" => gap(
            "binding_unknown",
            "Firmware describes a battery, but driver binding could not be verified.",
            "Check the OS battery driver inventory from a trusted local session.",
        ),
        "unresolved" if path.ends_with(".battery.inventory") => gap(
            "inventory_unconfirmed",
            "No complete list of system batteries is available.",
            "Use battery.present for occupancy. An empty enumeration alone cannot establish an empty bay.",
        ),
        "unresolved" if battery => {
            let bound = power.is_some_and(|t| t.battery_bound_drivers.is_some_and(|n| n > 0));
            let why = if bound {
                "A battery driver is bound, but the OS has no current pack reading."
            } else {
                "The OS has no current system battery reading. An empty bay and an inaccessible pack remain possible."
            };
            let past = match e
                .last_known
                .as_ref()
                .filter(|h| h.source == "linux/kernel.current_boot")
                .map(|h| h.state.as_str())
            {
                Some("absent") => " This boot recorded an empty slot. Occupancy can change.",
                Some("present") => " This boot recorded an installed pack. Occupancy can change.",
                _ => "",
            };
            gap(
                "presence_unknown",
                format!("{why}{past}"),
                if bound {
                    "If the pack was removed, no action is needed. Otherwise check the OS battery view and refresh."
                } else {
                    "If a pack is expected, check battery.supported and the native power service. Leave reserve unknown."
                },
            )
        }
        "unknown" if path == "system.power.battery.supported" => gap(
            "support_unknown",
            "No provider confirmed battery support. A missing pack alone cannot establish lack of support.",
            "If relevant, check the platform’s native power inventory.",
        ),
        "unknown" if matches!(path, "system.power.source" | "system.power.external.online") => gap(
            "supply_unknown",
            "The OS did not establish the current supply. A powered host alone cannot confirm mains power.",
            "For jobs that require uninterrupted power, verify the supply independently.",
        ),
        "disabled" if path.starts_with("system.power.") => gap(
            "mode_unavailable",
            "The OS reports this sleep mode is currently unavailable.",
            "Review the native power settings and power.readiness if this mode is needed.",
        ),
        "unknown"
            if matches!(
                path,
                "system.power.sleep.available" | "system.power.hibernate.available"
            ) =>
        {
            gap(
                "mode_unknown",
                "The OS did not report whether this mode can be used.",
                "Check the native power manager and power.coverage.",
            )
        }
        "incomplete" => gap(
            "incomplete",
            "The provider could not establish complete inventory coverage.",
            "Check individual readings before relying on totals.",
        ),
        "unavailable" | "empty_inventory" if path == "system.thermal.readings" => gap(
            "sensor_unavailable",
            "No usable temperature reading was returned.",
            "Check OS sensor visibility and optional sensor tools. No temperature can be inferred.",
        ),
        "unavailable" if path == "system.storage.drive.health" => gap(
            "drive_unreported",
            "No drive health data was reported. Volume capacity alone cannot establish drive health.",
            "Review device support and native diagnostic access. Check package suggestions for an applicable helper.",
        ),
        "unavailable" if path == "system.compute.gpu.acceleration" => gap(
            "profiles_unreported",
            "No usable acceleration profiles were reported. GPU presence alone cannot establish codec support.",
            "Check the graphics driver, session and any suggested profile inspection tool.",
        ),
        "empty_inventory" | "unavailable" if path.starts_with("system.audio.") => gap(
            "audio_endpoints",
            "No accessible endpoints were confirmed for this role.",
            "If audio is expected, check the audio service and the signed-in user’s default device.",
        ),
        "empty_inventory" | "unavailable" if path == "system.display.inventory" => gap(
            "display_outputs",
            "No graphical output was confirmed for this session.",
            "For an interactive host, verify its display session and compositor. A headless host needs no change.",
        ),
        "unavailable" if battery => gap(
            "measurement_unavailable",
            "The OS did not provide this battery measurement.",
            "Review battery.present and the per-pack inventory. Runtime may only be reported during discharge.",
        ),
        "unavailable" | "unknown" => gap(
            "unobserved",
            "The provider returned no conclusive observation for this value.",
            "Review the provider and its prerequisites with describe, then refresh if needed.",
        ),
        // Zero matches, known negatives and untested declarations are not faults.
        _ => None,
    };
}

/// Resolve the feature in the host's current suggestion set. Never suggest a
/// battery fix from general power-analysis tools or a codec from GPU presence.
pub(super) fn target(s: &PackageSuggestion) -> &str {
    match s.id.as_str() {
        "disk-health" | "nvme-health" => "system.storage.drive.health",
        "hardware-sensors" => "system.thermal.readings",
        "power-wol" => "system.power.wake_on_lan.inventory",
        "display-outputs" => "system.display.inventory",
        "media-codecs" if s.capability == "system.audio.inventory" => {
            "system.audio.playback.inventory"
        }
        _ if s.category == "acceleration" => "system.compute.gpu.acceleration",
        _ => &s.capability,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::signal;
    #[test]
    fn optional_media_can_link_to_working_displays_without_opening_a_gap() {
        use s2_spec::SetupItemStatus;
        let mut d = crate::context::descriptors(&[])
            .into_iter()
            .find(|d| d.namespace == "system.display.inventory")
            .unwrap();
        d.availability = s2_spec::CapabilityAvailability::available();
        d.availability.setup_item_id = Some("media.ffmpeg".into());
        for status in [
            None,
            Some(SetupItemStatus::optional),
            Some(SetupItemStatus::satisfied),
        ] {
            assert!(crate::evidence::declaration(&d, status).gap.is_none());
        }
        assert_eq!(
            crate::evidence::declaration(&d, Some(SetupItemStatus::action_needed))
                .gap
                .unwrap()
                .code,
            "setup"
        );
    }

    #[test]
    fn firmware_binding_history_and_current_absence_stay_distinct() {
        let mut t = PowerTelemetry {
            battery_firmware_nodes: Some(3),
            ..Default::default()
        };
        for (drivers, code) in [(None, "binding_unknown"), (Some(0), "driver_unbound")] {
            t.battery_bound_drivers = drivers;
            let mut e = signal("firmware_only", "fixture", "low");
            explain("system.power.battery.supported", &mut e, Some(&t));
            assert_eq!(e.gap.unwrap().code, code);
        }
        t.battery_bound_drivers = Some(1);
        let mut e = signal("unresolved", "fixture", "unknown");
        e.last_known = Some(s2_spec::HistoricalSignal {
            state: "absent".into(),
            source: "linux/kernel.current_boot".into(),
            observed_at_ms: 1,
        });
        explain("system.power.battery.present", &mut e, Some(&t));
        assert!(e.gap.unwrap().explanation.contains("empty slot"));
        for basis in [
            "absent",
            "inapplicable",
            "declared",
            "present",
            "driver_bound",
        ] {
            let mut e = signal(basis, "fixture", "high");
            explain("system.power.battery.present", &mut e, Some(&t));
            assert!(e.gap.is_none());
        }
    }
}
