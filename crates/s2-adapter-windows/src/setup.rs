//! OS-aware read-only Windows host setup, firewall, privilege, and readiness probing.
//!
//! Pure safe Rust (zero `unsafe`). Separates bounded subprocess/filesystem probing
//! ([`collect_windows_setup`]) from deterministic report synthesis
//! ([`synthesize_windows_setup`]) so all decision branches and `netsh` parsers can be
//! unit-tested cleanly on any platform without mutating host state.

use s2_engine::HostFacts;
use s2_spec::{
    AdapterInfo, ElevationLevel, SetupCategory, SetupCheckItem, SetupItemStatus, SetupReport,
};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const RULE_NAME_TCP_7722: &str = "S2 Semantic Substrate (TCP 7722)";
const RULE_NAME_MDNS_5353: &str = "S2 Semantic Substrate (mDNS UDP 5353)";
const SCHEDULED_TASK_NAME: &str = "S2Daemon";

const CMD_FIREWALL_TCP_7722: &str = "powershell -NoProfile -Command \"New-NetFirewallRule -DisplayName 'S2 Semantic Substrate (TCP 7722)' -Direction Inbound -Protocol TCP -LocalPort 7722 -Action Allow -Profile Private\"";
const CMD_FIREWALL_MDNS_5353: &str = "powershell -NoProfile -Command \"New-NetFirewallRule -DisplayName 'S2 Semantic Substrate (mDNS UDP 5353)' -Direction Inbound -Protocol UDP -LocalPort 5353 -Action Allow -Profile Private\"";
const CMD_DAEMON_SCHTASKS: &str =
    "schtasks /Create /SC ONLOGON /TN S2Daemon /TR \"s2 serve --bind 0.0.0.0:7722 --read-only\" /F";

const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(3);

/// Snapshot of probed Windows host setup, firewall, privilege, and daemon state.
///
/// Decouples live host probing from deterministic [`SetupReport`] synthesis so every
/// branch can be exhaustively unit-tested without modifying host firewall or task state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsSetupProbe {
    pub host: String,
    pub os_version: String,
    pub adapter_id: String,
    pub caller: String,
    pub caller_elevated: bool,
    /// True if any Windows Defender Firewall profile (Domain/Private/Public) has `State ON`.
    pub firewall_active: bool,
    /// True if `netsh advfirewall show allprofiles state` succeeded.
    pub firewall_probe_ok: bool,
    /// Profile names reported as `State ON` (e.g. `["Domain", "Private"]`).
    pub active_firewall_profiles: Vec<String>,
    /// True if an enabled inbound allow rule for TCP 7722 is present.
    pub tcp_7722_allowed: bool,
    /// True if an enabled inbound allow rule for mDNS UDP 5353 is present.
    pub mdns_5353_allowed: bool,
    /// True if the `S2Daemon` Scheduled Task or a Windows Startup entry for `s2` exists.
    pub daemon_autostart_configured: bool,
    /// Optional human-readable observation for the daemon autostart check.
    pub daemon_detail: Option<String>,
    /// True if at least one active physical monitor or WDDM Indirect Display (IDD) virtual driver is detected.
    pub has_display_or_virtual_driver: bool,
}

/// Parses `netsh advfirewall show allprofiles state` output and returns `true`
/// if any profile (Domain, Private, or Public) reports `State ON`.
pub fn parse_netsh_firewall_active(output: &str) -> bool {
    output.lines().any(|line| {
        let mut parts = line.split_whitespace();
        match (parts.next(), parts.next(), parts.next()) {
            (Some(key), Some(val), None) => {
                key.eq_ignore_ascii_case("state") && val.eq_ignore_ascii_case("on")
            }
            _ => false,
        }
    })
}

/// Parses `netsh advfirewall show allprofiles state` output and returns the names
/// of profiles whose state is `ON` (e.g. `["Domain", "Private"]`).
pub fn parse_netsh_active_profiles(output: &str) -> Vec<String> {
    let mut active = Vec::new();
    let mut current_profile: Option<String> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("---") {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.ends_with("profile settings:") {
            let name = line
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim()
                .to_owned();
            if !name.is_empty() {
                current_profile = Some(name);
            }
            continue;
        }
        let mut parts = line.split_whitespace();
        if let (Some(key), Some(val), None) = (parts.next(), parts.next(), parts.next())
            && key.eq_ignore_ascii_case("state")
        {
            if val.eq_ignore_ascii_case("on")
                && let Some(profile) = current_profile.take()
                && !active.contains(&profile)
            {
                active.push(profile);
            } else {
                current_profile = None;
            }
        }
    }

    active
}

/// Parses `netsh advfirewall firewall show rule name="..."` output and returns `true`
/// if at least one matching enabled inbound allow rule is present.
pub fn parse_netsh_rule_exists(output: &str) -> bool {
    let blocks = parse_netsh_rule_blocks(output);
    blocks.iter().any(|block| {
        let enabled = block
            .enabled
            .as_deref()
            .is_none_or(|v| v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("true"));
        let direction_in = block
            .direction
            .as_deref()
            .is_none_or(|v| v.eq_ignore_ascii_case("in") || v.eq_ignore_ascii_case("inbound"));
        let action_allow = block
            .action
            .as_deref()
            .is_none_or(|v| v.eq_ignore_ascii_case("allow"));
        enabled && direction_in && action_allow
    })
}

/// Parses `netsh advfirewall firewall show rule name=all dir=in [verbose]` output and returns
/// `true` if any enabled inbound allow rule explicitly opens `port` for `protocol` (e.g. `7722`, `"TCP"`)
/// for either any program or `s2.exe`.
///
/// Rules with `LocalPort: Any` are intentionally excluded so unrelated program-scoped rules do not
/// cause false positives.
pub fn parse_netsh_port_rule_allowed(output: &str, port: u16, protocol: &str) -> bool {
    let blocks = parse_netsh_rule_blocks(output);
    blocks.iter().any(|block| {
        let enabled = block
            .enabled
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("true"));
        let direction_in = block
            .direction
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("in") || v.eq_ignore_ascii_case("inbound"));
        let action_allow = block
            .action
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("allow"));
        let proto_match = block
            .protocol
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case(protocol) || v.eq_ignore_ascii_case("any"));
        let port_match = block
            .local_port
            .as_deref()
            .is_some_and(|v| port_spec_matches(v, port));
        let program_ok = block.program.as_deref().is_none_or(|v| {
            let trimmed = v.trim();
            trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("any")
                || trimmed.to_ascii_lowercase().ends_with("s2.exe")
        });

        enabled && direction_in && action_allow && proto_match && port_match && program_ok
    })
}

#[derive(Default)]
struct NetshRuleBlock {
    enabled: Option<String>,
    direction: Option<String>,
    protocol: Option<String>,
    local_port: Option<String>,
    action: Option<String>,
    program: Option<String>,
}

fn parse_netsh_rule_blocks(output: &str) -> Vec<NetshRuleBlock> {
    let mut blocks = Vec::new();
    let mut current: Option<NetshRuleBlock> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("---") {
            continue;
        }
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim();
        let val = raw_val.trim();

        if key.eq_ignore_ascii_case("Rule Name") {
            if let Some(prev) = current.take() {
                blocks.push(prev);
            }
            if !val.is_empty() {
                current = Some(NetshRuleBlock::default());
            }
            continue;
        }

        let Some(block) = current.as_mut() else {
            continue;
        };

        if key.eq_ignore_ascii_case("Enabled") {
            block.enabled = Some(val.to_owned());
        } else if key.eq_ignore_ascii_case("Direction") {
            block.direction = Some(val.to_owned());
        } else if key.eq_ignore_ascii_case("Protocol") {
            block.protocol = Some(val.to_owned());
        } else if key.eq_ignore_ascii_case("LocalPort") {
            block.local_port = Some(val.to_owned());
        } else if key.eq_ignore_ascii_case("Action") {
            block.action = Some(val.to_owned());
        } else if key.eq_ignore_ascii_case("Program") {
            block.program = Some(val.to_owned());
        }
    }

    if let Some(last) = current {
        blocks.push(last);
    }
    blocks
}

fn port_spec_matches(spec: &str, target_port: u16) -> bool {
    for token in spec.split(',') {
        let trimmed = token.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("any") {
            continue;
        }
        if let Some((start_s, end_s)) = trimmed.split_once('-') {
            if let (Ok(start), Ok(end)) =
                (start_s.trim().parse::<u16>(), end_s.trim().parse::<u16>())
                && start <= target_port
                && target_port <= end
            {
                return true;
            }
        } else if let Ok(p) = trimmed.parse::<u16>()
            && p == target_port
        {
            return true;
        }
    }
    false
}

/// Deterministically synthesizes a Windows [`SetupReport`] from a [`WindowsSetupProbe`].
pub fn synthesize_windows_setup(probe: &WindowsSetupProbe) -> SetupReport {
    let mut items = Vec::with_capacity(4);

    // 1. Network & Fleet Discovery: Windows Defender Firewall
    let firewall_item = build_firewall_item(probe);
    items.push(firewall_item);

    // 2. Privileges & Deep Visibility: UAC Elevation
    let uac_item = if probe.caller_elevated {
        SetupCheckItem {
            id: "privileges.uac".into(),
            category: SetupCategory::privileges,
            title: "UAC Administrator elevation".into(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: "uac".into(),
            impact_without: "Read-only telemetry, DXGI 60Hz capture, WASAPI audio, Media Foundation hardware H.264/AAC, and `--dry-run` plans work as a standard user.".into(),
            unlocks: "Live Win32 SCM service mutations (`start`/`stop`/`restart`) and privileged EventLog queries.".into(),
            detected_detail: format!(
                "Caller `{}` is running with an elevated UAC Administrator token.",
                probe.caller
            ),
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        }
    } else {
        SetupCheckItem {
            id: "privileges.uac".into(),
            category: SetupCategory::privileges,
            title: "UAC Administrator elevation".into(),
            status: SetupItemStatus::optional,
            requires_elevation: true,
            elevation_tool: "uac".into(),
            impact_without: "Read-only telemetry, DXGI 60Hz capture, WASAPI audio, Media Foundation hardware H.264/AAC, and `--dry-run` plans work as a standard user.".into(),
            unlocks: "Live Win32 SCM service mutations (`start`/`stop`/`restart`) and privileged EventLog queries.".into(),
            detected_detail: format!(
                "Caller `{}` is running with a standard (non-elevated) Windows token.",
                probe.caller
            ),
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        }
    };
    items.push(uac_item);

    // 3. Media & Desktop Enhancements: Native Windows DXGI/WIC/WASAPI/MF stack
    items.push(SetupCheckItem {
        id: "media.windows_native".into(),
        category: SetupCategory::media_desktop,
        title: "Native Windows media & desktop stack".into(),
        status: SetupItemStatus::satisfied,
        requires_elevation: false,
        elevation_tool: String::new(),
        impact_without: "All display capture, audio loopback, image encoding, and H.264/AAC pipelines are built in.".into(),
        unlocks: "60Hz DXGI Desktop Duplication, WIC PNG/JPEG, WASAPI loopback, and hardware Media Foundation H.264/AAC.".into(),
        detected_detail: "Windows built-in DXGI Desktop Duplication, WIC, WASAPI loopback, and Media Foundation H.264/AAC are available natively with zero external dependencies.".into(),
        native_commands: Vec::new(),
        config_snippet: None,
        auto_applicable: false,
    });

    if !probe.has_display_or_virtual_driver {
        items.push(SetupCheckItem {
            id: "media-virtual-display".into(),
            category: SetupCategory::media_desktop,
            title: "Install WDDM Indirect Display (IDD) virtual display driver".into(),
            status: SetupItemStatus::optional,
            requires_elevation: true,
            elevation_tool: "uac".into(),
            impact_without: "All host telemetry, Win32 services, audio, and CLI/MCP queries work normally without a display.".into(),
            unlocks: "Headless Windows display capture (`system.display.virtual`) via a signed WDDM Indirect Display driver (e.g. Virtual Display Driver / Parsec VDD).".into(),
            detected_detail: "No active physical monitor or Windows WDDM Indirect Display (IDD) virtual display driver was detected.".into(),
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        });
    }

    // 4. Daemon & Autostart: Scheduled Task `S2Daemon` or Startup entry
    let daemon_item = if probe.daemon_autostart_configured {
        SetupCheckItem {
            id: "daemon.schtasks".into(),
            category: SetupCategory::daemon,
            title: "Automatic S² daemon startup at Windows logon".into(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without: "Start on demand anytime with `s2 launch` or `s2 serve`.".into(),
            unlocks: "Automatic background `s2 serve --read-only` startup at Windows logon.".into(),
            detected_detail: probe.daemon_detail.clone().unwrap_or_else(|| {
                "Scheduled Task `S2Daemon` or Windows Startup entry is configured.".into()
            }),
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        }
    } else {
        SetupCheckItem {
            id: "daemon.schtasks".into(),
            category: SetupCategory::daemon,
            title: "Automatic S² daemon startup at Windows logon".into(),
            status: SetupItemStatus::optional,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without: "Start on demand anytime with `s2 launch` or `s2 serve`.".into(),
            unlocks: "Automatic background `s2 serve --read-only` startup at Windows logon.".into(),
            detected_detail: probe.daemon_detail.clone().unwrap_or_else(|| {
                "No `S2Daemon` Scheduled Task or Windows Startup folder entry detected.".into()
            }),
            native_commands: vec![CMD_DAEMON_SCHTASKS.into()],
            config_snippet: None,
            auto_applicable: false,
        }
    };
    items.push(daemon_item);

    SetupReport::from_items(
        probe.host.clone(),
        "windows".into(),
        probe.os_version.clone(),
        "scm".into(),
        probe.adapter_id.clone(),
        probe.caller.clone(),
        probe.caller_elevated,
        items,
    )
}

fn build_firewall_item(probe: &WindowsSetupProbe) -> SetupCheckItem {
    let impact_without = "Local CLI, localhost Web Console (`http://127.0.0.1:7722`), and outbound `s2 lan` queries work normally.";
    let unlocks = "Inbound LAN `s2 lan/<host>` queries and mDNS peer discovery from other machines.";

    let profile_suffix = if probe.active_firewall_profiles.is_empty() {
        String::new()
    } else {
        format!(" ({})", probe.active_firewall_profiles.join(", "))
    };

    if !probe.firewall_active || (probe.tcp_7722_allowed && probe.mdns_5353_allowed) {
        let detected_detail = if !probe.firewall_probe_ok {
            "Windows Defender Firewall state could not be queried via `netsh`; no blocking rules confirmed.".into()
        } else if !probe.firewall_active {
            "Windows Defender Firewall is OFF across all profiles (Domain, Private, Public).".into()
        } else {
            format!(
                "Windows Defender Firewall active{profile_suffix}; inbound allow rules present for TCP 7722 and mDNS UDP 5353."
            )
        };

        SetupCheckItem {
            id: "firewall.windows".into(),
            category: SetupCategory::network_fleet,
            title: "Allow S² fleet ports in Windows Defender Firewall".into(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: "uac".into(),
            impact_without: impact_without.into(),
            unlocks: unlocks.into(),
            detected_detail,
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        }
    } else {
        let mut missing = Vec::new();
        let mut native_commands = Vec::new();
        if !probe.tcp_7722_allowed {
            missing.push("TCP 7722");
            native_commands.push(CMD_FIREWALL_TCP_7722.into());
        }
        if !probe.mdns_5353_allowed {
            missing.push("mDNS UDP 5353");
            native_commands.push(CMD_FIREWALL_MDNS_5353.into());
        }

        let detected_detail = format!(
            "Windows Defender Firewall active{profile_suffix}; missing inbound allow rule(s): {}.",
            missing.join(", ")
        );

        SetupCheckItem {
            id: "firewall.windows".into(),
            category: SetupCategory::network_fleet,
            title: "Allow S² fleet ports in Windows Defender Firewall".into(),
            status: SetupItemStatus::action_needed,
            requires_elevation: true,
            elevation_tool: "uac".into(),
            impact_without: impact_without.into(),
            unlocks: unlocks.into(),
            detected_detail,
            native_commands,
            config_snippet: None,
            auto_applicable: true,
        }
    }
}

/// Probes the live Windows host using bounded read-only `netsh` / `schtasks` checks and
/// startup folder inspection, then synthesizes a [`SetupReport`].
pub fn collect_windows_setup(info: &AdapterInfo, facts: &HostFacts) -> SetupReport {
    let caller_elevated = matches!(
        info.elevation,
        ElevationLevel::elevated | ElevationLevel::system
    );

    let (firewall_probe_ok, firewall_active, active_firewall_profiles) = probe_firewall_state();

    let (tcp_7722_allowed, mdns_5353_allowed) = if firewall_active {
        let mut tcp_ok = probe_named_firewall_rule(RULE_NAME_TCP_7722);
        let mdns_ok = probe_named_firewall_rule(RULE_NAME_MDNS_5353);

        // If the S²-named TCP 7722 rule is absent, also check for any generic inbound allow rule
        // opening TCP port 7722 (e.g. created manually by an administrator).
        if !tcp_ok && let Some(res) = run_bounded_command(
            "netsh",
            &[
                "advfirewall",
                "firewall",
                "show",
                "rule",
                "name=all",
                "dir=in",
                "verbose",
            ],
            SUBPROCESS_TIMEOUT,
        ) {
            tcp_ok = parse_netsh_port_rule_allowed(&res.stdout, 7722, "TCP");
        }

        (tcp_ok, mdns_ok)
    } else {
        (false, false)
    };

    let (daemon_autostart_configured, daemon_detail) = probe_daemon_autostart();

    #[cfg(windows)]
    let has_display_or_virtual_driver = crate::display::probe_virtual_display_status().available;
    #[cfg(not(windows))]
    let has_display_or_virtual_driver = true;

    let probe = WindowsSetupProbe {
        host: facts.hostname.clone(),
        os_version: facts.os_version.clone(),
        adapter_id: info.adapter_id.clone(),
        caller: info.caller_user.clone(),
        caller_elevated,
        firewall_active,
        firewall_probe_ok,
        active_firewall_profiles,
        tcp_7722_allowed,
        mdns_5353_allowed,
        daemon_autostart_configured,
        daemon_detail,
        has_display_or_virtual_driver,
    };

    synthesize_windows_setup(&probe)
}

fn probe_firewall_state() -> (bool, bool, Vec<String>) {
    match run_bounded_command(
        "netsh",
        &["advfirewall", "show", "allprofiles", "state"],
        SUBPROCESS_TIMEOUT,
    ) {
        Some(res) if res.success || !res.stdout.trim().is_empty() => {
            let active = parse_netsh_firewall_active(&res.stdout);
            let profiles = parse_netsh_active_profiles(&res.stdout);
            (true, active, profiles)
        }
        _ => (false, false, Vec::new()),
    }
}

fn probe_named_firewall_rule(rule_name: &str) -> bool {
    let name_arg = format!("name={rule_name}");
    match run_bounded_command(
        "netsh",
        &["advfirewall", "firewall", "show", "rule", &name_arg],
        SUBPROCESS_TIMEOUT,
    ) {
        Some(res) => parse_netsh_rule_exists(&res.stdout),
        None => false,
    }
}

fn probe_daemon_autostart() -> (bool, Option<String>) {
    if let Some(res) = run_bounded_command(
        "schtasks",
        &["/Query", "/TN", SCHEDULED_TASK_NAME],
        SUBPROCESS_TIMEOUT,
    ) && res.success
    {
        return (
            true,
            Some("Scheduled Task `S2Daemon` is registered for Windows logon.".into()),
        );
    }

    if let Some(appdata) = std::env::var_os("APPDATA") {
        let startup_dir = Path::new(&appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Startup");
        if let Some(entry_name) = find_s2_startup_entry(&startup_dir) {
            return (
                true,
                Some(format!(
                    "Windows Startup folder entry `{entry_name}` is configured."
                )),
            );
        }
    }

    (
        false,
        Some("No `S2Daemon` Scheduled Task or Windows Startup folder entry detected.".into()),
    )
}

fn find_s2_startup_entry(startup_dir: &Path) -> Option<String> {
    let entries = std::fs::read_dir(startup_dir).ok()?;
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if is_s2_startup_filename(&name) {
            return Some(name.into_owned());
        }
    }
    None
}

fn is_s2_startup_filename(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let stem = lower
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(lower.as_str());
    stem == "s2"
        || stem == "s2daemon"
        || stem.starts_with("s2-")
        || stem.starts_with("s2_")
        || stem.starts_with("s2 ")
}

struct CommandResult {
    success: bool,
    stdout: String,
    #[allow(dead_code)]
    stderr: String,
}

/// Runs an external command with a strict wall-clock timeout while draining stdout/stderr
/// concurrently so large outputs (like `netsh show rule name=all`) can never pipe-deadlock.
fn run_bounded_command(program: &str, args: &[&str], timeout: Duration) -> Option<CommandResult> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().ok()?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();

    status.map(|s| CommandResult {
        success: s.success(),
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_probe() -> WindowsSetupProbe {
        WindowsSetupProbe {
            host: "win-workstation".into(),
            os_version: "Windows 11 Pro 24H2".into(),
            adapter_id: "windows/win32+dxgi+scm".into(),
            caller: "alice".into(),
            caller_elevated: false,
            firewall_active: true,
            firewall_probe_ok: true,
            active_firewall_profiles: vec!["Domain".into(), "Private".into()],
            tcp_7722_allowed: false,
            mdns_5353_allowed: false,
            daemon_autostart_configured: false,
            daemon_detail: None,
            has_display_or_virtual_driver: true,
        }
    }

    #[test]
    fn parse_netsh_firewall_active_detects_on_and_off_profiles() {
        let mixed = "\r\n\
Domain Profile Settings: \r\n\
----------------------------------------------------------------------\r\n\
State                                 ON\r\n\
\r\n\
Private Profile Settings: \r\n\
----------------------------------------------------------------------\r\n\
State                                 OFF\r\n\
\r\n\
Public Profile Settings: \r\n\
----------------------------------------------------------------------\r\n\
State                                 OFF\r\n\
Ok.\r\n";
        assert!(parse_netsh_firewall_active(mixed));
        assert_eq!(parse_netsh_active_profiles(mixed), vec!["Domain"]);

        let all_off = "\
Domain Profile Settings:
----------------------------------------------------------------------
State                                 OFF

Private Profile Settings:
----------------------------------------------------------------------
State                                 OFF

Public Profile Settings:
----------------------------------------------------------------------
State                                 OFF
Ok.
";
        assert!(!parse_netsh_firewall_active(all_off));
        assert!(parse_netsh_active_profiles(all_off).is_empty());

        let all_on = "\
Domain Profile Settings:
State ON
Private Profile Settings:
State ON
Public Profile Settings:
State ON
";
        assert!(parse_netsh_firewall_active(all_on));
        assert_eq!(
            parse_netsh_active_profiles(all_on),
            vec!["Domain", "Private", "Public"]
        );

        assert!(!parse_netsh_firewall_active(""));
        assert!(!parse_netsh_firewall_active("Some unrelated text ON"));
    }

    #[test]
    fn parse_netsh_rule_exists_handles_present_missing_disabled_and_block() {
        let present = "\r\n\
Rule Name:                            S2 Semantic Substrate (TCP 7722)\r\n\
----------------------------------------------------------------------\r\n\
Enabled:                              Yes\r\n\
Direction:                            In\r\n\
Profiles:                             Private\r\n\
Grouping:                             \r\n\
LocalIP:                              Any\r\n\
RemoteIP:                             Any\r\n\
Protocol:                             TCP\r\n\
LocalPort:                            7722\r\n\
RemotePort:                           Any\r\n\
Edge traversal:                       No\r\n\
Action:                               Allow\r\n\
Ok.\r\n";
        assert!(parse_netsh_rule_exists(present));

        let missing = "\r\nNo rules match the specified criteria.\r\n\r\n";
        assert!(!parse_netsh_rule_exists(missing));
        assert!(!parse_netsh_rule_exists(""));

        let disabled = "\
Rule Name:                            S2 Semantic Substrate (TCP 7722)
----------------------------------------------------------------------
Enabled:                              No
Direction:                            In
Action:                               Allow
";
        assert!(!parse_netsh_rule_exists(disabled));

        let blocked = "\
Rule Name:                            S2 Semantic Substrate (TCP 7722)
----------------------------------------------------------------------
Enabled:                              Yes
Direction:                            In
Action:                               Block
";
        assert!(!parse_netsh_rule_exists(blocked));

        let outbound_only = "\
Rule Name:                            S2 Semantic Substrate (TCP 7722)
----------------------------------------------------------------------
Enabled:                              Yes
Direction:                            Out
Action:                               Allow
";
        assert!(!parse_netsh_rule_exists(outbound_only));
    }

    #[test]
    fn parse_netsh_port_rule_allowed_matches_generic_7722_and_ignores_unrelated() {
        let output = "\
Rule Name:                            Chrome mDNS
----------------------------------------------------------------------
Enabled:                              Yes
Direction:                            In
Protocol:                             UDP
LocalPort:                            5353
Program:                              C:\\Program Files\\Google\\Chrome\\chrome.exe
Action:                               Allow

Rule Name:                            Custom S2 HTTP Port
----------------------------------------------------------------------
Enabled:                              Yes
Direction:                            In
Protocol:                             TCP
LocalPort:                            7720-7725
Program:                              Any
Action:                               Allow
";
        assert!(parse_netsh_port_rule_allowed(output, 7722, "TCP"));
        assert!(!parse_netsh_port_rule_allowed(output, 7722, "UDP"));
        // Program-scoped Chrome rule must not count as a generic mDNS rule for S2.
        assert!(!parse_netsh_port_rule_allowed(output, 5353, "UDP"));

        let any_port_only = "\
Rule Name:                            Unrelated App Any Port
----------------------------------------------------------------------
Enabled:                              Yes
Direction:                            In
Protocol:                             TCP
LocalPort:                            Any
Action:                               Allow
";
        assert!(!parse_netsh_port_rule_allowed(any_port_only, 7722, "TCP"));
    }

    #[test]
    fn synthesize_firewall_on_missing_rules_is_action_needed_and_not_ready_for_fleet() {
        let probe = base_probe();
        let report = synthesize_windows_setup(&probe);

        assert!(report.ready_for_core);
        assert!(!report.ready_for_fleet);
        assert_eq!(report.os_family, "windows");
        assert_eq!(report.init_system, "scm");
        assert_eq!(report.action_needed_count, 1);
        assert_eq!(report.manual_declarative_count, 0);
        assert_eq!(report.optional_count, 2); // privileges.uac + daemon.schtasks
        assert_eq!(report.satisfied_count, 1); // media.windows_native

        let fw = report
            .items
            .iter()
            .find(|i| i.id == "firewall.windows")
            .expect("firewall.windows item");
        assert_eq!(fw.category, SetupCategory::network_fleet);
        assert_eq!(fw.status, SetupItemStatus::action_needed);
        assert!(fw.requires_elevation);
        assert_eq!(fw.elevation_tool, "uac");
        assert!(fw.auto_applicable);
        assert_eq!(fw.native_commands.len(), 2);
        assert!(fw.native_commands[0].contains("S2 Semantic Substrate (TCP 7722)"));
        assert!(fw.native_commands[1].contains("S2 Semantic Substrate (mDNS UDP 5353)"));
        assert!(fw.detected_detail.contains("TCP 7722"));
        assert!(fw.detected_detail.contains("mDNS UDP 5353"));
    }

    #[test]
    fn synthesize_firewall_on_with_rules_present_is_satisfied_and_ready_for_fleet() {
        let mut probe = base_probe();
        probe.tcp_7722_allowed = true;
        probe.mdns_5353_allowed = true;

        let report = synthesize_windows_setup(&probe);

        assert!(report.ready_for_core);
        assert!(report.ready_for_fleet);
        assert_eq!(report.action_needed_count, 0);
        assert_eq!(report.satisfied_count, 2); // firewall.windows + media.windows_native

        let fw = report
            .items
            .iter()
            .find(|i| i.id == "firewall.windows")
            .expect("firewall.windows item");
        assert_eq!(fw.status, SetupItemStatus::satisfied);
        assert!(!fw.requires_elevation);
        assert!(!fw.auto_applicable);
        assert!(fw.native_commands.is_empty());
    }

    #[test]
    fn synthesize_firewall_off_is_satisfied_and_ready_for_fleet() {
        let mut probe = base_probe();
        probe.firewall_active = false;
        probe.active_firewall_profiles.clear();

        let report = synthesize_windows_setup(&probe);

        assert!(report.ready_for_fleet);
        let fw = report
            .items
            .iter()
            .find(|i| i.id == "firewall.windows")
            .expect("firewall.windows item");
        assert_eq!(fw.status, SetupItemStatus::satisfied);
        assert!(fw.detected_detail.contains("OFF"));
    }

    #[test]
    fn synthesize_firewall_partial_rule_emits_only_missing_command() {
        let mut probe = base_probe();
        probe.tcp_7722_allowed = true;
        probe.mdns_5353_allowed = false;

        let report = synthesize_windows_setup(&probe);

        assert!(!report.ready_for_fleet);
        let fw = report
            .items
            .iter()
            .find(|i| i.id == "firewall.windows")
            .expect("firewall.windows item");
        assert_eq!(fw.status, SetupItemStatus::action_needed);
        assert_eq!(fw.native_commands.len(), 1);
        assert!(fw.native_commands[0].contains("mDNS UDP 5353"));
    }

    #[test]
    fn synthesize_standard_vs_elevated_caller_and_daemon_state() {
        // Standard caller, no daemon
        let std_report = synthesize_windows_setup(&base_probe());
        assert!(!std_report.caller_elevated);
        let uac_std = std_report
            .items
            .iter()
            .find(|i| i.id == "privileges.uac")
            .expect("privileges.uac");
        assert_eq!(uac_std.status, SetupItemStatus::optional);
        assert!(uac_std.requires_elevation);
        assert_eq!(uac_std.elevation_tool, "uac");
        assert!(!uac_std.auto_applicable);

        let daemon_std = std_report
            .items
            .iter()
            .find(|i| i.id == "daemon.schtasks")
            .expect("daemon.schtasks");
        assert_eq!(daemon_std.status, SetupItemStatus::optional);
        assert!(!daemon_std.requires_elevation);
        assert!(!daemon_std.auto_applicable);
        assert_eq!(daemon_std.native_commands, vec![CMD_DAEMON_SCHTASKS]);

        // Media item is always satisfied natively on Windows
        let media = std_report
            .items
            .iter()
            .find(|i| i.id == "media.windows_native")
            .expect("media.windows_native");
        assert_eq!(media.category, SetupCategory::media_desktop);
        assert_eq!(media.status, SetupItemStatus::satisfied);
        assert!(media.detected_detail.contains("DXGI Desktop Duplication"));

        // Elevated caller + daemon configured + rules present -> all 4 satisfied
        let mut full_probe = base_probe();
        full_probe.caller_elevated = true;
        full_probe.tcp_7722_allowed = true;
        full_probe.mdns_5353_allowed = true;
        full_probe.daemon_autostart_configured = true;
        full_probe.daemon_detail = Some("Scheduled Task `S2Daemon` is registered.".into());

        let full_report = synthesize_windows_setup(&full_probe);
        assert!(full_report.caller_elevated);
        assert!(full_report.ready_for_core);
        assert!(full_report.ready_for_fleet);
        assert_eq!(full_report.satisfied_count, 4);
        assert_eq!(full_report.optional_count, 0);
        assert_eq!(full_report.action_needed_count, 0);

        let uac_elev = full_report
            .items
            .iter()
            .find(|i| i.id == "privileges.uac")
            .expect("privileges.uac");
        assert_eq!(uac_elev.status, SetupItemStatus::satisfied);
        assert!(!uac_elev.requires_elevation);

        let daemon_ok = full_report
            .items
            .iter()
            .find(|i| i.id == "daemon.schtasks")
            .expect("daemon.schtasks");
        assert_eq!(daemon_ok.status, SetupItemStatus::satisfied);
        assert!(daemon_ok.native_commands.is_empty());
    }

    #[test]
    fn startup_filename_matching_is_precise() {
        assert!(is_s2_startup_filename("s2.lnk"));
        assert!(is_s2_startup_filename("S2Daemon.bat"));
        assert!(is_s2_startup_filename("s2-serve.cmd"));
        assert!(is_s2_startup_filename("s2_daemon.vbs"));
        assert!(is_s2_startup_filename("S2 Agent.lnk"));
        assert!(!is_s2_startup_filename("s2000-utility.lnk"));
        assert!(!is_s2_startup_filename("desktop.ini"));
    }

    #[test]
    fn synthesize_headless_windows_emits_readonly_virtual_display_hint() {
        let mut headless = base_probe();
        headless.has_display_or_virtual_driver = false;
        let report = synthesize_windows_setup(&headless);
        let item = report
            .items
            .iter()
            .find(|i| i.id == "media-virtual-display")
            .expect("media-virtual-display item");
        assert_eq!(item.category, SetupCategory::media_desktop);
        assert_eq!(item.status, SetupItemStatus::optional);
        assert!(!item.auto_applicable);

        // Omitted when a physical monitor or WDDM IDD virtual driver is present.
        let with_display = synthesize_windows_setup(&base_probe());
        assert!(
            !with_display
                .items
                .iter()
                .any(|i| i.id == "media-virtual-display")
        );
    }
}
