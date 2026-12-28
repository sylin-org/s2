use serde::{Deserialize, Serialize};

/// Operational category for an S² host setup / privilege / readiness item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(non_camel_case_types)]
pub enum SetupCategory {
    network_fleet,
    privileges,
    media_desktop,
    daemon,
}

impl SetupCategory {
    /// Human-readable category heading for CLI and UI presentation.
    pub const fn label(self) -> &'static str {
        match self {
            Self::network_fleet => "Network & Fleet Discovery",
            Self::privileges => "Privileges & Deep Visibility",
            Self::media_desktop => "Media & Desktop Enhancements",
            Self::daemon => "Daemon & Autostart",
        }
    }

    /// Canonical snake_case identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::network_fleet => "network_fleet",
            Self::privileges => "privileges",
            Self::media_desktop => "media_desktop",
            Self::daemon => "daemon",
        }
    }

    /// Parses user-friendly category aliases (e.g. `network`, `fleet`, `priv`, `media`, `daemon`).
    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "network_fleet" | "network" | "fleet" | "firewall" | "lan" => Some(Self::network_fleet),
            "privileges" | "privilege" | "priv" | "sudo" | "elevation" => Some(Self::privileges),
            "media_desktop" | "media" | "desktop" | "display" | "audio" => {
                Some(Self::media_desktop)
            }
            "daemon" | "autostart" | "service" | "persistence" => Some(Self::daemon),
            _ => None,
        }
    }

    /// Ordered display sequence for categorized checklists.
    pub const ALL: &'static [Self] = &[
        Self::network_fleet,
        Self::privileges,
        Self::media_desktop,
        Self::daemon,
    ];
}

/// Readiness state of a single [`SetupCheckItem`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(non_camel_case_types)]
pub enum SetupItemStatus {
    /// Already satisfied on this host; no action required.
    satisfied,
    /// Action recommended/required for full operation (e.g. host firewall blocking fleet ports).
    action_needed,
    /// Declarative OS configuration change (e.g. NixOS `configuration.nix` or `pf.conf`)
    /// that S² surfaces as an exact snippet rather than mutating system config silently.
    manual_declarative,
    /// Core read-only telemetry works without this; applying unlocks optional capabilities.
    optional,
}

impl SetupItemStatus {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::satisfied => "OK",
            Self::action_needed => "NEEDED",
            Self::manual_declarative => "CONFIG",
            Self::optional => "OPTIONAL",
        }
    }
}

/// Single categorized host setup, firewall, privilege, or optional capability check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupCheckItem {
    /// Stable identifier (e.g. `firewall.nixos`, `firewall.ufw`, `privileges.service_control`).
    pub id: String,
    pub category: SetupCategory,
    pub title: String,
    pub status: SetupItemStatus,
    /// Whether applying `native_commands` requires elevated privileges (`sudo`/`doas`/UAC).
    pub requires_elevation: bool,
    /// Detected OS elevation helper (`"sudo"`, `"doas"`, `"uac"`, `"su"`, or `""`).
    #[serde(default)]
    pub elevation_tool: String,
    /// Honest explanation of what already works without taking this action.
    pub impact_without: String,
    /// Concrete capability or operational behavior unlocked by taking this action.
    pub unlocks: String,
    /// Live observation produced by the host OS probe.
    pub detected_detail: String,
    /// Exact OS-native shell/PowerShell commands to satisfy this item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub native_commands: Vec<String>,
    /// Optional declarative config snippet (e.g. `configuration.nix`, `pf.conf`, systemd unit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_snippet: Option<String>,
    /// Whether `s2 setup` can execute `native_commands` directly with explicit user consent.
    pub auto_applicable: bool,
}

/// Categorized host setup, privilege, and readiness report returned by `s2 setup` and `GET /api/v1/s2?c=setup`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupReport {
    pub host: String,
    pub os_family: String,
    pub distro: String,
    pub init_system: String,
    pub adapter_id: String,
    pub caller: String,
    pub caller_elevated: bool,
    /// Core read-only S² inspection is ready (always true when the native adapter runs cleanly).
    pub ready_for_core: bool,
    /// True when no `network_fleet` item requires firewall or port configuration.
    pub ready_for_fleet: bool,
    pub action_needed_count: usize,
    pub manual_declarative_count: usize,
    pub optional_count: usize,
    /// Advisory only. Excluded from readiness and every automatic setup action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_package_count: Option<usize>,
    pub satisfied_count: usize,
    pub items: Vec<SetupCheckItem>,
}

impl SetupReport {
    /// Constructs a [`SetupReport`] and automatically computes all readiness counts and flags.
    // The public report constructor accepts independent host, caller and check data.
    #[allow(clippy::too_many_arguments)]
    pub fn from_items(
        host: String,
        os_family: String,
        distro: String,
        init_system: String,
        adapter_id: String,
        caller: String,
        caller_elevated: bool,
        items: Vec<SetupCheckItem>,
    ) -> Self {
        let mut report = Self {
            host,
            os_family,
            distro,
            init_system,
            adapter_id,
            caller,
            caller_elevated,
            ready_for_core: true,
            ready_for_fleet: true,
            action_needed_count: 0,
            manual_declarative_count: 0,
            optional_count: 0,
            suggested_package_count: None,
            satisfied_count: 0,
            items,
        };
        report.recompute_summary();
        report
    }

    /// Recomputes summary counters and `ready_for_fleet` from `self.items`.
    pub fn recompute_summary(&mut self) {
        self.action_needed_count = self
            .items
            .iter()
            .filter(|i| i.status == SetupItemStatus::action_needed)
            .count();
        self.manual_declarative_count = self
            .items
            .iter()
            .filter(|i| i.status == SetupItemStatus::manual_declarative)
            .count();
        self.optional_count = self
            .items
            .iter()
            .filter(|i| i.status == SetupItemStatus::optional)
            .count();
        self.satisfied_count = self
            .items
            .iter()
            .filter(|i| i.status == SetupItemStatus::satisfied)
            .count();
        self.ready_for_fleet = !self.items.iter().any(|i| {
            i.category == SetupCategory::network_fleet
                && matches!(
                    i.status,
                    SetupItemStatus::action_needed | SetupItemStatus::manual_declarative
                )
        });
    }

    /// Returns a filtered clone containing only items matching `category`.
    pub fn filter_category(&self, category: SetupCategory) -> Self {
        let filtered_items: Vec<SetupCheckItem> = self
            .items
            .iter()
            .filter(|i| i.category == category)
            .cloned()
            .collect();
        let mut out = Self {
            items: filtered_items,
            ..self.clone()
        };
        out.recompute_summary();
        out.ready_for_fleet = self.ready_for_fleet;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_category_parsing_and_report_summary_work() {
        assert_eq!(
            SetupCategory::parse_str("network"),
            Some(SetupCategory::network_fleet)
        );
        assert_eq!(
            SetupCategory::parse_str("priv"),
            Some(SetupCategory::privileges)
        );
        assert_eq!(
            SetupCategory::parse_str("media"),
            Some(SetupCategory::media_desktop)
        );
        assert_eq!(
            SetupCategory::parse_str("autostart"),
            Some(SetupCategory::daemon)
        );
        assert_eq!(SetupCategory::parse_str("bogus"), None);

        let report = SetupReport::from_items(
            "test-host".into(),
            "linux".into(),
            "NixOS 26.11".into(),
            "systemd".into(),
            "linux/procfs+sysfs+systemd".into(),
            "test".into(),
            false,
            vec![
                SetupCheckItem {
                    id: "firewall.nixos".into(),
                    category: SetupCategory::network_fleet,
                    title: "Open fleet ports in NixOS firewall".into(),
                    status: SetupItemStatus::manual_declarative,
                    requires_elevation: true,
                    elevation_tool: "sudo".into(),
                    impact_without: "Local CLI and localhost web console work normally.".into(),
                    unlocks: "LAN mDNS discovery and remote `s2 peer.inventory` fleet queries."
                        .into(),
                    detected_detail: "firewall.service active; 7722/tcp blocked".into(),
                    native_commands: vec!["sudo nixos-rebuild switch".into()],
                    config_snippet: Some("networking.firewall.allowedTCPPorts = [ 7722 ];".into()),
                    auto_applicable: false,
                },
                SetupCheckItem {
                    id: "media.ffmpeg".into(),
                    category: SetupCategory::media_desktop,
                    title: "Install ffmpeg for H.264/AAC encoding".into(),
                    status: SetupItemStatus::optional,
                    requires_elevation: false,
                    elevation_tool: String::new(),
                    impact_without: "PNG, MJPEG, and WAV streams work in-process.".into(),
                    unlocks: "Live H.264/AAC MP4 media pipelines.".into(),
                    detected_detail: "ffmpeg not found in PATH".into(),
                    native_commands: Vec::new(),
                    config_snippet: None,
                    auto_applicable: false,
                },
            ],
        );

        assert!(report.ready_for_core);
        assert!(!report.ready_for_fleet);
        assert_eq!(report.manual_declarative_count, 1);
        assert_eq!(report.optional_count, 1);
        assert_eq!(report.action_needed_count, 0);
        assert_eq!(report.satisfied_count, 0);

        let media_only = report.filter_category(SetupCategory::media_desktop);
        assert_eq!(media_only.items.len(), 1);
        assert!(!media_only.ready_for_fleet);
    }
}
