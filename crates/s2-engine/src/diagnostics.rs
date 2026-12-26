//! Shared decoders for bounded, read-only tool output. Never return raw device
//! JSON, serial numbers, process names, or a caller-supplied device path.
use s2_spec::DiagnosticReading as Row;
use serde_json::Value;

pub fn smart(device: &str, json: &Value, rows: &mut Vec<Row>) {
    let before = rows.len();
    if let Some(passed) = json
        .pointer("/smart_status/passed")
        .and_then(Value::as_bool)
    {
        rows.push(Row::status(
            "storage",
            device,
            "smart_health",
            if passed { "passed" } else { "failed" },
            "smartctl",
        ));
    }
    for (path, key, unit) in [
        ("/temperature/current", "temperature", "°C"),
        ("/power_on_time/hours", "power_on_hours", "h"),
        (
            "/nvme_smart_health_information_log/percentage_used",
            "endurance_used",
            "%",
        ),
        (
            "/nvme_smart_health_information_log/media_errors",
            "media_errors",
            "count",
        ),
    ] {
        if let Some(value) = json.pointer(path).and_then(Value::as_f64) {
            rows.push(Row::reading(
                "storage", device, key, value, unit, "smartctl",
            ));
        }
    }
    if rows.len() == before {
        rows.push(Row::status(
            "storage",
            device,
            "smart_health",
            "unavailable",
            "smartctl",
        ));
    }
}

pub fn profiles(device: &str, text: &str, rows: &mut Vec<Row>) {
    let mut capabilities = std::collections::BTreeSet::new();
    for line in text.lines() {
        let Some((profile, entry)) = line.trim().split_once(':') else {
            continue;
        };
        let Some(profile) = profile.trim().strip_prefix("VAProfile") else {
            continue;
        };
        let entry = entry.trim();
        if profile == "None"
            || profile.is_empty()
            || profile.len() > 48
            || !profile
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            continue;
        }
        let kind = match entry {
            "VAEntrypointVLD" => "decode_profile",
            "VAEntrypointEncSlice" | "VAEntrypointEncSliceLP" | "VAEntrypointEncPicture" => {
                "encode_profile"
            }
            _ => continue,
        };
        capabilities.insert((kind, profile));
    }
    if capabilities.is_empty() {
        rows.push(Row::status(
            "acceleration",
            device,
            "video_profiles",
            "unavailable",
            "vainfo",
        ));
    }
    for (kind, profile) in capabilities.into_iter().take(96) {
        rows.push(Row::status("acceleration", device, kind, profile, "vainfo"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn telemetry_uses_typed_linq_and_preserves_unknowns() {
        use crate::{FixtureAdapter, S2Engine, S2Response};
        let engine = S2Engine::new(std::sync::Arc::new(FixtureAdapter));
        assert!(engine.execute_str("power.telemetry select plan").is_ok());
        for (query, key, value) in [
            (
                "diagnostics where category=sensors select device,value",
                "device",
                "cpu",
            ),
            (
                "power.inhibitors where scope=sleep select holder",
                "holder",
                "network",
            ),
            ("power.history take 1 select event", "event", "boot"),
            (
                "power.telemetry select source,battery_percent",
                "source",
                "external",
            ),
        ] {
            let S2Response::QueryResult { rows, .. } = engine.execute_str(query).unwrap() else {
                panic!()
            };
            assert_eq!(rows[0][key], value);
            if key == "source" {
                assert!(rows[0]["battery_percent"].is_null())
            }
        }
    }

    #[test]
    fn failing_disks_are_not_discarded_and_unknown_health_is_not_success() {
        let mut rows = Vec::new();
        smart(
            "drive",
            &serde_json::json!({"smart_status":{"passed":false},"serial_number":"private","temperature":{"current":39}}),
            &mut rows,
        );
        smart("idle", &Value::Null, &mut rows);
        assert_eq!(rows[0].state.as_deref(), Some("failed"));
        assert_eq!(rows[1].value, Some(39.0));
        assert_eq!(rows[2].state.as_deref(), Some("unavailable"));
        assert!(!serde_json::to_string(&rows).unwrap().contains("private"));
    }
    #[test]
    fn profiles_report_driver_claims_and_deduplicate_entry_points() {
        let mut rows = Vec::new();
        profiles(
            "renderD128",
            " VAProfileH264High : VAEntrypointVLD\n VAProfileH264High : VAEntrypointEncSlice\n VAProfileH264High : VAEntrypointEncSliceLP",
            &mut rows,
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].metric, "decode_profile");
        assert_eq!(rows[1].metric, "encode_profile");
    }
}
