use crate::cmd::command_in_path;
#[cfg(unix)]
use crate::cmd::{PROBE_TIMEOUT, run_cmd_capture};
use s2_engine::HostFacts;
use s2_spec::{AdapterInfo, SetupCategory, SetupCheckItem, SetupItemStatus, SetupReport};
use std::fs;
use std::path::Path;

const PF_CONF_SNIPPET: &str = "\
# /etc/pf.conf
pass in proto tcp to port 7722
pass in proto udp to port 5353";

const IPFW_RULES_SNIPPET: &str = "\
# FreeBSD ipfw rules for S2 fleet API (7722/tcp) and mDNS (5353/udp)
ipfw add allow tcp from any to me dst-port 7722
ipfw add allow udp from any to any dst-port 5353";

const FREEBSD_RCD_S2_SNIPPET: &str = "\
#!/bin/sh
# /usr/local/etc/rc.d/s2 (chmod +x)
#
# PROVIDE: s2
# REQUIRE: NETWORKING
# KEYWORD: shutdown

. /etc/rc.subr

name=\"s2\"
rcvar=\"s2_enable\"

load_rc_config $name
: ${s2_enable:=\"NO\"}
: ${s2_bin:=\"/usr/local/bin/s2\"}
: ${s2_flags:=\"serve --port 7722\"}

pidfile=\"/var/run/${name}.pid\"
command=\"/usr/sbin/daemon\"
command_args=\"-P ${pidfile} -r -f -T ${name} ${s2_bin} ${s2_flags}\"

run_rc_command \"$1\"";

/// Detected FreeBSD privilege elevation helper preference order:
/// already root (`""`) > `doas` > `sudo` > `su -m root -c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreeBsdElevation {
    Root,
    Doas,
    Sudo,
    Su,
}

impl FreeBsdElevation {
    /// Selects the preferred elevation helper from caller privilege and PATH availability.
    pub fn detect(caller_elevated: bool, has_doas: bool, has_sudo: bool) -> Self {
        if caller_elevated {
            Self::Root
        } else if has_doas {
            Self::Doas
        } else if has_sudo {
            Self::Sudo
        } else {
            Self::Su
        }
    }

    /// Canonical tool name stored in [`SetupCheckItem::elevation_tool`].
    pub const fn tool_name(self) -> &'static str {
        match self {
            Self::Root => "",
            Self::Doas => "doas",
            Self::Sudo => "sudo",
            Self::Su => "su",
        }
    }

    /// Human-readable command prefix shown in diagnostic text.
    pub const fn display_hint(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Doas => "doas",
            Self::Sudo => "sudo",
            Self::Su => "su -m root -c",
        }
    }

    /// Formats a privileged shell command using the detected elevation helper.
    pub fn wrap(self, cmd: &str) -> String {
        match self {
            Self::Root => cmd.to_owned(),
            Self::Doas => format!("doas {cmd}"),
            Self::Sudo => format!("sudo {cmd}"),
            Self::Su => format!("su -m root -c '{cmd}'"),
        }
    }
}

/// Pure, unit-testable snapshot of FreeBSD host setup and readiness signals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FreeBsdSetupProbe {
    pub hostname: String,
    pub os_version: String,
    pub adapter_id: String,
    pub caller: String,
    pub caller_elevated: bool,
    pub has_doas: bool,
    pub has_sudo: bool,
    pub has_ffmpeg: bool,
    pub pf_enabled_in_rc_conf: bool,
    pub pf_service_running: bool,
    /// Raw contents of `/etc/pf.conf` when readable.
    pub pf_conf_content: Option<String>,
    pub ipfw_enabled_in_rc_conf: bool,
    pub ipfw_service_running: bool,
    pub rcd_script_installed: bool,
    pub s2_enabled_in_rc_conf: bool,
}

/// Parses FreeBSD `rc.conf` style `key="YES"` / `key=yes` / `key='1'` assignments.
///
/// Follows `rc.subr(8)` semantics: ignores `#` comments, accepts `YES`/`TRUE`/`ON`/`1`
/// case-insensitively, and applies last-assignment-wins precedence.
pub fn parse_rc_conf_flag(content: &str, key: &str) -> bool {
    let mut enabled = false;
    for raw_line in content.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export ") {
            line = rest.trim_start();
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        if lhs.trim() != key {
            continue;
        }
        let value = strip_shell_value(rhs);
        enabled = matches!(
            value.to_ascii_lowercase().as_str(),
            "yes" | "true" | "on" | "1"
        );
    }
    enabled
}

fn strip_shell_value(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return &rest[..end];
        }
        return rest.trim();
    }
    if let Some(rest) = trimmed.strip_prefix('\'') {
        if let Some(end) = rest.find('\'') {
            return &rest[..end];
        }
        return rest.trim();
    }
    let before_comment = trimmed.split('#').next().unwrap_or(trimmed);
    before_comment.trim()
}

/// Returns `true` if `/etc/pf.conf` mentions `port` as a standalone decimal token on a
/// non-comment, non-`block` line.
pub fn pf_conf_mentions_port(content: &str, port: u16) -> bool {
    let needle = port.to_string();
    for raw_line in content.lines() {
        let code = raw_line.split('#').next().unwrap_or("").trim();
        if code.is_empty() {
            continue;
        }
        let lower = code.to_ascii_lowercase();
        if lower == "block" || lower.starts_with("block ") || lower.starts_with("block\t") {
            continue;
        }
        if contains_port_token(code, &needle) {
            return true;
        }
    }
    false
}

fn contains_port_token(line: &str, needle: &str) -> bool {
    let bytes = line.as_bytes();
    let nlen = needle.len();
    let mut start = 0;
    while let Some(pos) = line[start..].find(needle) {
        let abs = start + pos;
        let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_digit();
        let after_idx = abs + nlen;
        let after_ok = after_idx == bytes.len() || !bytes[after_idx].is_ascii_digit();
        if before_ok && after_ok {
            return true;
        }
        start = abs + nlen;
    }
    false
}

/// Parses `service pf onestatus` stdout/exit status to determine if `pf` is actively enabled.
pub fn parse_pf_onestatus(stdout: &str, success: bool) -> bool {
    if !success {
        return false;
    }
    let lower = stdout.to_ascii_lowercase();
    lower.contains("status: enabled")
        || (lower.contains("enabled") && !lower.contains("disabled") && !lower.contains("not "))
}

/// Parses `service ipfw onestatus` stdout/exit status to determine if `ipfw` is actively enabled.
pub fn parse_ipfw_onestatus(stdout: &str, success: bool) -> bool {
    if !success {
        return false;
    }
    let lower = stdout.to_ascii_lowercase();
    lower.contains("enabled") && !lower.contains("not enabled") && !lower.contains("disabled")
}

/// Pure synthesis core converting a [`FreeBsdSetupProbe`] into a categorized [`SetupReport`].
pub fn synthesize_freebsd_setup(probe: &FreeBsdSetupProbe) -> SetupReport {
    let elev = FreeBsdElevation::detect(probe.caller_elevated, probe.has_doas, probe.has_sudo);
    let elev_tool = elev.tool_name().to_owned();

    let items = vec![
        // 1. Network & Fleet Discovery (pf / ipfw)
        build_firewall_item(probe, elev, &elev_tool),
        // 2. Privileges & Deep Visibility
        build_service_control_item(probe, elev, &elev_tool),
        SetupCheckItem {
            id: "privileges.socket_pids".to_owned(),
            category: SetupCategory::privileges,
            title: "Unprivileged root socket PID visibility".to_owned(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without: "No action needed.".to_owned(),
            unlocks:
                "Real root process PIDs for listening TCP/UDP sockets in `s2 network.socket.inventory` and `s2 doctor`."
                    .to_owned(),
            detected_detail:
                "FreeBSD `sockstat -46l` already exposes real root socket PIDs to unprivileged callers."
                    .to_owned(),
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        },
        // 3. Media & Desktop Enhancements
        build_ffmpeg_item(probe, elev, &elev_tool),
        // 4. Daemon & Autostart (rc.d)
        build_rcd_daemon_item(probe, elev, &elev_tool),
    ];

    SetupReport::from_items(
        probe.hostname.clone(),
        "freebsd".to_owned(),
        probe.os_version.clone(),
        "rc.d".to_owned(),
        probe.adapter_id.clone(),
        probe.caller.clone(),
        probe.caller_elevated,
        items,
    )
}

fn build_firewall_item(
    probe: &FreeBsdSetupProbe,
    elev: FreeBsdElevation,
    elev_tool: &str,
) -> SetupCheckItem {
    let pf_active = probe.pf_enabled_in_rc_conf || probe.pf_service_running;
    let ipfw_active = probe.ipfw_enabled_in_rc_conf || probe.ipfw_service_running;

    if pf_active {
        let pf_allows_7722 = probe
            .pf_conf_content
            .as_deref()
            .is_some_and(|c| pf_conf_mentions_port(c, 7722));
        let pf_allows_5353 = probe
            .pf_conf_content
            .as_deref()
            .is_some_and(|c| pf_conf_mentions_port(c, 5353));

        let active_reason = match (probe.pf_enabled_in_rc_conf, probe.pf_service_running) {
            (true, true) => "pf_enable=\"YES\" in /etc/rc.conf and `service pf onestatus` active",
            (true, false) => "pf_enable=\"YES\" in /etc/rc.conf",
            (false, true) => "`service pf onestatus` reports pf enabled",
            (false, false) => unreachable!(),
        };

        if !pf_allows_7722 {
            let conf_reason = if probe.pf_conf_content.is_some() {
                "/etc/pf.conf does not mention port 7722"
            } else {
                "/etc/pf.conf is missing or unreadable (cannot verify port 7722)"
            };
            return SetupCheckItem {
                id: "firewall.pf".to_owned(),
                category: SetupCategory::network_fleet,
                title: "Allow S² fleet ports in FreeBSD pf (/etc/pf.conf)".to_owned(),
                status: SetupItemStatus::manual_declarative,
                requires_elevation: true,
                elevation_tool: elev_tool.to_owned(),
                impact_without: "Local CLI and localhost web console work normally; inbound LAN fleet queries (7722/tcp) and mDNS (5353/udp) may be blocked by pf.".to_owned(),
                unlocks: "Inbound LAN `s2 peer.inventory` fleet queries (7722/tcp) and zero-config mDNS discovery (5353/udp).".to_owned(),
                detected_detail: format!("FreeBSD pf active ({active_reason}); {conf_reason}."),
                native_commands: vec![elev.wrap("service pf reload")],
                config_snippet: Some(PF_CONF_SNIPPET.to_owned()),
                auto_applicable: false,
            };
        }

        let detail = if pf_allows_5353 {
            format!(
                "FreeBSD pf active ({active_reason}); /etc/pf.conf mentions ports 7722 and 5353."
            )
        } else {
            format!(
                "FreeBSD pf active ({active_reason}); /etc/pf.conf mentions port 7722 (optional: add UDP 5353 for mDNS discovery)."
            )
        };
        return SetupCheckItem {
            id: "firewall.pf".to_owned(),
            category: SetupCategory::network_fleet,
            title: "FreeBSD pf firewall allows S² fleet ports".to_owned(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without: "No action needed.".to_owned(),
            unlocks:
                "Inbound LAN `s2 peer.inventory` fleet queries (7722/tcp) and mDNS discovery (5353/udp)."
                    .to_owned(),
            detected_detail: detail,
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        };
    }

    if ipfw_active {
        let active_reason = match (probe.ipfw_enabled_in_rc_conf, probe.ipfw_service_running) {
            (true, true) => {
                "firewall_enable=\"YES\" in /etc/rc.conf and `service ipfw onestatus` active"
            }
            (true, false) => "firewall_enable=\"YES\" in /etc/rc.conf",
            (false, true) => "`service ipfw onestatus` reports ipfw enabled",
            (false, false) => unreachable!(),
        };
        return SetupCheckItem {
            id: "firewall.ipfw".to_owned(),
            category: SetupCategory::network_fleet,
            title: "Allow S² fleet ports in FreeBSD ipfw".to_owned(),
            status: SetupItemStatus::manual_declarative,
            requires_elevation: true,
            elevation_tool: elev_tool.to_owned(),
            impact_without: "Local CLI and localhost web console work normally; inbound LAN fleet queries (7722/tcp) and mDNS (5353/udp) may be blocked by ipfw.".to_owned(),
            unlocks: "Inbound LAN `s2 peer.inventory` fleet queries (7722/tcp) and zero-config mDNS discovery (5353/udp).".to_owned(),
            detected_detail: format!(
                "FreeBSD ipfw active ({active_reason}); add allow rules for 7722/tcp and 5353/udp."
            ),
            native_commands: vec![
                elev.wrap("ipfw add allow tcp from any to me dst-port 7722"),
                elev.wrap("ipfw add allow udp from any to any dst-port 5353"),
            ],
            config_snippet: Some(IPFW_RULES_SNIPPET.to_owned()),
            auto_applicable: false,
        };
    }

    SetupCheckItem {
        id: "firewall.freebsd".to_owned(),
        category: SetupCategory::network_fleet,
        title: "FreeBSD host firewall permits S² fleet ports".to_owned(),
        status: SetupItemStatus::satisfied,
        requires_elevation: false,
        elevation_tool: String::new(),
        impact_without: "No action needed.".to_owned(),
        unlocks: "Inbound LAN `s2 peer.inventory` fleet queries (7722/tcp) and mDNS discovery (5353/udp)."
            .to_owned(),
        detected_detail: "No active pf/ipfw host firewall blocking 7722/tcp or 5353/udp".to_owned(),
        native_commands: Vec::new(),
        config_snippet: None,
        auto_applicable: false,
    }
}

fn build_service_control_item(
    probe: &FreeBsdSetupProbe,
    elev: FreeBsdElevation,
    elev_tool: &str,
) -> SetupCheckItem {
    let impact_without = "All read-only inspection (`s2 this`, `s2 doctor`, `s2 network.socket.inventory` with real root PIDs via `sockstat`, and `--dry-run` plans) works unprivileged.";
    let unlocks =
        "Live `rc.d` mutations (`service <name> start|stop|restart` and `sysrc <name>_enable=YES|NO`).";

    if probe.caller_elevated {
        SetupCheckItem {
            id: "privileges.service_control".to_owned(),
            category: SetupCategory::privileges,
            title: "Elevated privileges for live rc.d service control".to_owned(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without: impact_without.to_owned(),
            unlocks: unlocks.to_owned(),
            detected_detail: format!(
                "Caller `{}` is elevated (root); live `rc.d` service control is ready.",
                probe.caller
            ),
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        }
    } else {
        SetupCheckItem {
            id: "privileges.service_control".to_owned(),
            category: SetupCategory::privileges,
            title: "Elevate for live rc.d service control".to_owned(),
            status: SetupItemStatus::optional,
            requires_elevation: true,
            elevation_tool: elev_tool.to_owned(),
            impact_without: impact_without.to_owned(),
            unlocks: unlocks.to_owned(),
            detected_detail: format!(
                "Running unprivileged as `{}`; elevation helper `{}` available for live rc.d mutations.",
                probe.caller,
                elev.display_hint()
            ),
            native_commands: vec![elev.wrap("s2 run service[<name>].restart --dry-run")],
            config_snippet: None,
            auto_applicable: false,
        }
    }
}

fn build_ffmpeg_item(
    probe: &FreeBsdSetupProbe,
    elev: FreeBsdElevation,
    elev_tool: &str,
) -> SetupCheckItem {
    let impact_without = "Pure-Rust PNG, MJPEG, and WAV pipelines work in-process; native OSS audio works via `/dev/sndstat` + `mixer`.";
    let unlocks = "H.264, AAC, MP3, and MKV/MP4 transcoding.";

    if probe.has_ffmpeg {
        SetupCheckItem {
            id: "media.ffmpeg".to_owned(),
            category: SetupCategory::media_desktop,
            title: "ffmpeg available for media transcoding".to_owned(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without: impact_without.to_owned(),
            unlocks: unlocks.to_owned(),
            detected_detail: "`ffmpeg` found in PATH.".to_owned(),
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        }
    } else {
        SetupCheckItem {
            id: "media.ffmpeg".to_owned(),
            category: SetupCategory::media_desktop,
            title: "Install ffmpeg for H.264/AAC/MP3 transcoding".to_owned(),
            status: SetupItemStatus::optional,
            requires_elevation: true,
            elevation_tool: elev_tool.to_owned(),
            impact_without: impact_without.to_owned(),
            unlocks: unlocks.to_owned(),
            detected_detail: "`ffmpeg` not found in PATH.".to_owned(),
            native_commands: vec![elev.wrap("pkg install -y ffmpeg")],
            config_snippet: None,
            auto_applicable: false,
        }
    }
}

fn build_rcd_daemon_item(
    probe: &FreeBsdSetupProbe,
    elev: FreeBsdElevation,
    elev_tool: &str,
) -> SetupCheckItem {
    let impact_without =
        "On-demand CLI inspection and foreground `s2 serve` work without a boot service.";
    let unlocks = "Automatic `daemon(8)`-supervised `s2 serve` startup across reboots via `service s2 start|stop|status`.";

    if probe.rcd_script_installed && probe.s2_enabled_in_rc_conf {
        SetupCheckItem {
            id: "daemon.rcd".to_owned(),
            category: SetupCategory::daemon,
            title: "FreeBSD rc.d daemon script for S²".to_owned(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without: impact_without.to_owned(),
            unlocks: unlocks.to_owned(),
            detected_detail:
                "/usr/local/etc/rc.d/s2 is installed and `s2_enable=\"YES\"` is enabled in `/etc/rc.conf`."
                    .to_owned(),
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        }
    } else {
        let detected_detail = match (probe.rcd_script_installed, probe.s2_enabled_in_rc_conf) {
            (false, false) => {
                "/usr/local/etc/rc.d/s2 is not installed and `s2_enable=\"YES\"` is not set in `/etc/rc.conf`."
            }
            (true, false) => {
                "/usr/local/etc/rc.d/s2 is installed, but `s2_enable=\"YES\"` is not set in `/etc/rc.conf`."
            }
            (false, true) => {
                "`s2_enable=\"YES\"` is set in `/etc/rc.conf`, but `/usr/local/etc/rc.d/s2` is missing."
            }
            (true, true) => unreachable!(),
        };
        SetupCheckItem {
            id: "daemon.rcd".to_owned(),
            category: SetupCategory::daemon,
            title: "Install FreeBSD rc.d daemon script for S²".to_owned(),
            status: SetupItemStatus::optional,
            requires_elevation: true,
            elevation_tool: elev_tool.to_owned(),
            impact_without: impact_without.to_owned(),
            unlocks: unlocks.to_owned(),
            detected_detail: detected_detail.to_owned(),
            native_commands: vec![
                elev.wrap("sysrc s2_enable=YES"),
                elev.wrap("service s2 start"),
            ],
            config_snippet: Some(FREEBSD_RCD_S2_SNIPPET.to_owned()),
            auto_applicable: false,
        }
    }
}

fn read_rc_conf_with_overlay(extra_rc_d_name: Option<&str>) -> String {
    let mut combined = String::new();
    for path in ["/etc/rc.conf", "/etc/rc.conf.local"] {
        if let Ok(text) = fs::read_to_string(path) {
            combined.push_str(&text);
            combined.push('\n');
        }
    }
    if let Some(name) = extra_rc_d_name {
        let drop_in = format!("/etc/rc.conf.d/{name}");
        if let Ok(text) = fs::read_to_string(&drop_in) {
            combined.push_str(&text);
            combined.push('\n');
        }
    }
    combined
}

#[cfg(unix)]
fn probe_pf_running() -> bool {
    run_cmd_capture("service", &["pf", "onestatus"], PROBE_TIMEOUT)
        .ok()
        .is_some_and(|out| parse_pf_onestatus(&out.stdout_string(), out.success))
}

#[cfg(not(unix))]
fn probe_pf_running() -> bool {
    false
}

#[cfg(unix)]
fn probe_ipfw_running() -> bool {
    run_cmd_capture("service", &["ipfw", "onestatus"], PROBE_TIMEOUT)
        .ok()
        .is_some_and(|out| parse_ipfw_onestatus(&out.stdout_string(), out.success))
}

#[cfg(not(unix))]
fn probe_ipfw_running() -> bool {
    false
}

/// Live read-only FreeBSD host setup & readiness collector.
pub fn collect_freebsd_setup(info: &AdapterInfo, facts: &HostFacts) -> SetupReport {
    let pf_rc = read_rc_conf_with_overlay(Some("pf"));
    let ipfw_rc = read_rc_conf_with_overlay(Some("ipfw"));
    let s2_rc = read_rc_conf_with_overlay(Some("s2"));

    let pf_enabled_in_rc_conf = parse_rc_conf_flag(&pf_rc, "pf_enable");
    let ipfw_enabled_in_rc_conf = parse_rc_conf_flag(&ipfw_rc, "firewall_enable");
    let s2_enabled_in_rc_conf = parse_rc_conf_flag(&s2_rc, "s2_enable");

    let pf_service_running = probe_pf_running();
    let ipfw_service_running = probe_ipfw_running();

    let pf_conf_content = if pf_enabled_in_rc_conf || pf_service_running {
        fs::read_to_string("/etc/pf.conf").ok()
    } else {
        None
    };

    let probe = FreeBsdSetupProbe {
        hostname: facts.hostname.clone(),
        os_version: facts.os_version.clone(),
        adapter_id: info.adapter_id.clone(),
        caller: info.caller_user.clone(),
        caller_elevated: info.elevation.is_privileged(),
        has_doas: command_in_path("doas"),
        has_sudo: command_in_path("sudo"),
        has_ffmpeg: command_in_path("ffmpeg"),
        pf_enabled_in_rc_conf,
        pf_service_running,
        pf_conf_content,
        ipfw_enabled_in_rc_conf,
        ipfw_service_running,
        rcd_script_installed: Path::new("/usr/local/etc/rc.d/s2").is_file(),
        s2_enabled_in_rc_conf,
    };

    synthesize_freebsd_setup(&probe)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_item<'a>(report: &'a SetupReport, id: &str) -> &'a SetupCheckItem {
        report
            .items
            .iter()
            .find(|item| item.id == id)
            .unwrap_or_else(|| panic!("expected setup item `{id}` in report"))
    }

    #[test]
    fn rc_conf_flag_parser_handles_quotes_comments_and_precedence() {
        let rc = "\
# FreeBSD /etc/rc.conf
hostname=\"bsd-node-01\"
pf_enable=\"YES\" # packet filter
firewall_enable='NO'
s2_enable=yes
# s2_enable=\"NO\"
";
        assert!(parse_rc_conf_flag(rc, "pf_enable"));
        assert!(!parse_rc_conf_flag(rc, "firewall_enable"));
        assert!(parse_rc_conf_flag(rc, "s2_enable"));
        assert!(!parse_rc_conf_flag(rc, "missing_enable"));

        // Last assignment wins
        let overridden = "pf_enable=\"YES\"\npf_enable=\"NO\"\n";
        assert!(!parse_rc_conf_flag(overridden, "pf_enable"));

        // Exact key matching (avoid suffix/prefix collision)
        let collision = "my_pf_enable=\"YES\"\n";
        assert!(!parse_rc_conf_flag(collision, "pf_enable"));
    }

    #[test]
    fn pf_conf_port_scanner_ignores_comments_blocks_and_partial_numbers() {
        let pf_missing = "\
# pass in proto tcp to port 7722
block in proto tcp to port 7722
pass in proto tcp to port 17722
pass in proto tcp to port 77220
pass in proto tcp to port 22
";
        assert!(!pf_conf_mentions_port(pf_missing, 7722));

        let pf_allowed = "\
set skip on lo0
block in all
pass in proto tcp to port { 22, 7722 } # S2 fleet API
pass in proto udp to port 5353 # mDNS
";
        assert!(pf_conf_mentions_port(pf_allowed, 7722));
        assert!(pf_conf_mentions_port(pf_allowed, 5353));
    }

    #[test]
    fn onestatus_parsers_distinguish_enabled_and_disabled() {
        assert!(parse_pf_onestatus("Status: Enabled for 0 days 02:14:09\n", true));
        assert!(!parse_pf_onestatus("Status: Disabled\n", true));
        assert!(!parse_pf_onestatus("pfctl: /dev/pf: Permission denied\n", false));

        assert!(parse_ipfw_onestatus("ipfw is enabled\n", true));
        assert!(!parse_ipfw_onestatus("ipfw is not enabled\n", false));
        assert!(!parse_ipfw_onestatus("ipfw is not enabled\n", true));
    }

    #[test]
    fn elevation_helper_preference_order_is_root_doas_sudo_su() {
        assert_eq!(FreeBsdElevation::detect(true, true, true), FreeBsdElevation::Root);
        assert_eq!(FreeBsdElevation::detect(false, true, true), FreeBsdElevation::Doas);
        assert_eq!(FreeBsdElevation::detect(false, false, true), FreeBsdElevation::Sudo);
        assert_eq!(FreeBsdElevation::detect(false, false, false), FreeBsdElevation::Su);

        assert_eq!(FreeBsdElevation::Root.wrap("service pf reload"), "service pf reload");
        assert_eq!(FreeBsdElevation::Doas.wrap("service pf reload"), "doas service pf reload");
        assert_eq!(FreeBsdElevation::Sudo.wrap("service pf reload"), "sudo service pf reload");
        assert_eq!(
            FreeBsdElevation::Su.wrap("service pf reload"),
            "su -m root -c 'service pf reload'"
        );
    }

    #[test]
    fn active_pf_missing_7722_is_manual_declarative_and_not_fleet_ready() {
        let probe = FreeBsdSetupProbe {
            hostname: "bsd-edge-01".to_owned(),
            os_version: "FreeBSD 15.2-RELEASE".to_owned(),
            adapter_id: "freebsd/sysctl+zfs+rcd".to_owned(),
            caller: "operator".to_owned(),
            caller_elevated: false,
            has_doas: false,
            has_sudo: true,
            has_ffmpeg: true,
            pf_enabled_in_rc_conf: true,
            pf_service_running: true,
            pf_conf_content: Some("block in all\npass in proto tcp to port 22\n".to_owned()),
            ipfw_enabled_in_rc_conf: false,
            ipfw_service_running: false,
            rcd_script_installed: false,
            s2_enabled_in_rc_conf: false,
        };

        let report = synthesize_freebsd_setup(&probe);
        assert!(report.ready_for_core);
        assert!(!report.ready_for_fleet);
        assert_eq!(report.manual_declarative_count, 1);

        let pf = find_item(&report, "firewall.pf");
        assert_eq!(pf.category, SetupCategory::network_fleet);
        assert_eq!(pf.status, SetupItemStatus::manual_declarative);
        assert!(pf.requires_elevation);
        assert_eq!(pf.elevation_tool, "sudo");
        assert!(!pf.auto_applicable);
        assert_eq!(pf.native_commands, vec!["sudo service pf reload"]);
        let snippet = pf.config_snippet.as_deref().expect("pf.conf snippet");
        assert!(snippet.contains("# /etc/pf.conf"));
        assert!(snippet.contains("pass in proto tcp to port 7722"));
        assert!(snippet.contains("pass in proto udp to port 5353"));
    }

    #[test]
    fn active_pf_with_7722_and_5353_allowed_is_satisfied_and_fleet_ready() {
        let probe = FreeBsdSetupProbe {
            hostname: "bsd-edge-02".to_owned(),
            os_version: "FreeBSD 15.2-RELEASE".to_owned(),
            adapter_id: "freebsd/sysctl+zfs+rcd".to_owned(),
            caller: "operator".to_owned(),
            caller_elevated: false,
            has_doas: true,
            has_sudo: false,
            has_ffmpeg: false,
            pf_enabled_in_rc_conf: true,
            pf_service_running: true,
            pf_conf_content: Some(
                "block in all\npass in proto tcp to port 7722\npass in proto udp to port 5353\n"
                    .to_owned(),
            ),
            ipfw_enabled_in_rc_conf: false,
            ipfw_service_running: false,
            rcd_script_installed: false,
            s2_enabled_in_rc_conf: false,
        };

        let report = synthesize_freebsd_setup(&probe);
        assert!(report.ready_for_core);
        assert!(report.ready_for_fleet);
        assert_eq!(report.manual_declarative_count, 0);

        let pf = find_item(&report, "firewall.pf");
        assert_eq!(pf.status, SetupItemStatus::satisfied);
        assert!(!pf.requires_elevation);
        assert!(pf.native_commands.is_empty());
        assert!(pf.config_snippet.is_none());
        assert!(pf.detected_detail.contains("7722"));
        assert!(pf.detected_detail.contains("5353"));
    }

    #[test]
    fn active_ipfw_emits_manual_declarative_allow_rules() {
        let probe = FreeBsdSetupProbe {
            hostname: "bsd-gw-01".to_owned(),
            os_version: "FreeBSD 15.2-RELEASE".to_owned(),
            adapter_id: "freebsd/sysctl+zfs+rcd".to_owned(),
            caller: "operator".to_owned(),
            caller_elevated: false,
            has_doas: false,
            has_sudo: false,
            has_ffmpeg: false,
            pf_enabled_in_rc_conf: false,
            pf_service_running: false,
            pf_conf_content: None,
            ipfw_enabled_in_rc_conf: true,
            ipfw_service_running: true,
            rcd_script_installed: false,
            s2_enabled_in_rc_conf: false,
        };

        let report = synthesize_freebsd_setup(&probe);
        assert!(!report.ready_for_fleet);
        let ipfw = find_item(&report, "firewall.ipfw");
        assert_eq!(ipfw.category, SetupCategory::network_fleet);
        assert_eq!(ipfw.status, SetupItemStatus::manual_declarative);
        assert!(ipfw.requires_elevation);
        assert_eq!(ipfw.elevation_tool, "su");
        assert!(!ipfw.auto_applicable);
        assert_eq!(
            ipfw.native_commands,
            vec![
                "su -m root -c 'ipfw add allow tcp from any to me dst-port 7722'",
                "su -m root -c 'ipfw add allow udp from any to any dst-port 5353'",
            ]
        );
    }

    #[test]
    fn clean_wyse_5070_freebsd_15_2_host_unprivileged_doas() {
        let probe = FreeBsdSetupProbe {
            hostname: "wyse-5070".to_owned(),
            os_version: "FreeBSD 15.2-RELEASE".to_owned(),
            adapter_id: "freebsd/sysctl+zfs+rcd".to_owned(),
            caller: "admin".to_owned(),
            caller_elevated: false,
            has_doas: true,
            has_sudo: false,
            has_ffmpeg: false,
            pf_enabled_in_rc_conf: false,
            pf_service_running: false,
            pf_conf_content: None,
            ipfw_enabled_in_rc_conf: false,
            ipfw_service_running: false,
            rcd_script_installed: false,
            s2_enabled_in_rc_conf: false,
        };

        let report = synthesize_freebsd_setup(&probe);
        assert_eq!(report.host, "wyse-5070");
        assert_eq!(report.os_family, "freebsd");
        assert_eq!(report.distro, "FreeBSD 15.2-RELEASE");
        assert_eq!(report.init_system, "rc.d");
        assert_eq!(report.caller, "admin");
        assert!(!report.caller_elevated);
        assert!(report.ready_for_core);
        assert!(report.ready_for_fleet);
        assert_eq!(report.action_needed_count, 0);
        assert_eq!(report.manual_declarative_count, 0);
        assert_eq!(report.satisfied_count, 2);
        assert_eq!(report.optional_count, 3);

        // No pf/ipfw -> satisfied
        let fw = find_item(&report, "firewall.freebsd");
        assert_eq!(fw.status, SetupItemStatus::satisfied);
        assert_eq!(
            fw.detected_detail,
            "No active pf/ipfw host firewall blocking 7722/tcp or 5353/udp"
        );

        // Unprivileged service control -> optional with doas
        let svc = find_item(&report, "privileges.service_control");
        assert_eq!(svc.status, SetupItemStatus::optional);
        assert!(svc.requires_elevation);
        assert_eq!(svc.elevation_tool, "doas");
        assert!(!svc.auto_applicable);
        assert!(svc.impact_without.contains("sockstat"));
        assert!(svc.unlocks.contains("sysrc"));

        // sockstat root PIDs -> always satisfied on FreeBSD
        let sock = find_item(&report, "privileges.socket_pids");
        assert_eq!(sock.status, SetupItemStatus::satisfied);
        assert_eq!(
            sock.detected_detail,
            "FreeBSD `sockstat -46l` already exposes real root socket PIDs to unprivileged callers."
        );

        // Missing ffmpeg -> optional with doas pkg install
        let ffmpeg = find_item(&report, "media.ffmpeg");
        assert_eq!(ffmpeg.status, SetupItemStatus::optional);
        assert!(!ffmpeg.auto_applicable);
        assert_eq!(ffmpeg.elevation_tool, "doas");
        assert_eq!(ffmpeg.native_commands, vec!["doas pkg install -y ffmpeg"]);
        assert!(ffmpeg.impact_without.contains("/dev/sndstat"));

        // Missing rc.d script -> optional with daemon(8) snippet & doas commands
        let daemon = find_item(&report, "daemon.rcd");
        assert_eq!(daemon.status, SetupItemStatus::optional);
        assert!(daemon.requires_elevation);
        assert!(!daemon.auto_applicable);
        assert_eq!(daemon.elevation_tool, "doas");
        assert_eq!(
            daemon.native_commands,
            vec!["doas sysrc s2_enable=YES", "doas service s2 start"]
        );
        let rc_snippet = daemon.config_snippet.as_deref().expect("rc.d snippet");
        assert!(rc_snippet.contains("# /usr/local/etc/rc.d/s2"));
        assert!(rc_snippet.contains("/usr/sbin/daemon"));
        assert!(rc_snippet.contains("rcvar=\"s2_enable\""));
    }

    #[test]
    fn elevated_root_host_with_rcd_service_and_ffmpeg_is_fully_satisfied() {
        let probe = FreeBsdSetupProbe {
            hostname: "bsd-core-01".to_owned(),
            os_version: "FreeBSD 15.2-RELEASE".to_owned(),
            adapter_id: "freebsd/sysctl+zfs+rcd".to_owned(),
            caller: "root".to_owned(),
            caller_elevated: true,
            has_doas: false,
            has_sudo: false,
            has_ffmpeg: true,
            pf_enabled_in_rc_conf: false,
            pf_service_running: false,
            pf_conf_content: None,
            ipfw_enabled_in_rc_conf: false,
            ipfw_service_running: false,
            rcd_script_installed: true,
            s2_enabled_in_rc_conf: true,
        };

        let report = synthesize_freebsd_setup(&probe);
        assert!(report.caller_elevated);
        assert!(report.ready_for_core);
        assert!(report.ready_for_fleet);
        assert_eq!(report.action_needed_count, 0);
        assert_eq!(report.manual_declarative_count, 0);
        assert_eq!(report.optional_count, 0);
        assert_eq!(report.satisfied_count, 5);

        assert_eq!(
            find_item(&report, "firewall.freebsd").status,
            SetupItemStatus::satisfied
        );
        assert_eq!(
            find_item(&report, "privileges.service_control").status,
            SetupItemStatus::satisfied
        );
        assert_eq!(
            find_item(&report, "privileges.socket_pids").status,
            SetupItemStatus::satisfied
        );
        assert_eq!(
            find_item(&report, "media.ffmpeg").status,
            SetupItemStatus::satisfied
        );
        assert_eq!(
            find_item(&report, "daemon.rcd").status,
            SetupItemStatus::satisfied
        );
    }
}
