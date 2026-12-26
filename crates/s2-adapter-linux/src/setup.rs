use crate::command::{PROBE_TIMEOUT, command_in_path, non_empty_env, run_cmd_capture_bounded_with_env};
use s2_engine::HostFacts;
use s2_spec::{AdapterInfo, SetupCategory, SetupCheckItem, SetupItemStatus, SetupReport};
use std::fs;
use std::path::Path;

const MAX_PROBE_STDOUT_BYTES: usize = 256 * 1024;
const FLEET_TCP_PORT: u16 = 7722;
const FLEET_MDNS_UDP_PORT: u16 = 5353;

/// Pure, unit-testable snapshot of Linux host setup, firewall, privilege, media,
/// desktop, and daemon readiness signals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinuxSetupProbe {
    pub host: String,
    pub os_family: String,
    pub distro: String,
    pub os_release_id: String,
    pub os_release_id_like: String,
    pub is_ostree: bool,
    pub init_system: String,
    pub adapter_id: String,
    pub caller: String,
    pub caller_elevated: bool,
    /// Preferred elevation helper (`"sudo"`, `"doas"`, `"su"`, or `""` when already root / unavailable).
    pub elevation_tool: String,

    // Firewall signals (evaluated in priority order: NixOS -> ufw -> firewalld -> open)
    pub is_nixos: bool,
    pub nixos_firewall_active: bool,
    pub nixos_config_exists: bool,
    pub nixos_firewall_disabled: bool,
    pub nixos_allow_7722: bool,
    pub nixos_allow_5353: bool,

    pub ufw_active: bool,
    pub ufw_allow_7722: bool,
    pub ufw_allow_5353: bool,

    pub firewalld_running: bool,
    pub firewalld_allow_7722: bool,
    pub firewalld_allow_5353: bool,

    // Privilege & capability signals
    pub has_cap_dac_read_search: bool,
    pub has_setcap: bool,
    pub exe_path: String,
    pub console_vcsa_present: bool,
    pub console_vcsa_readable: bool,
    pub caller_in_tty_group: bool,

    // Media & desktop signals
    pub has_ffmpeg: bool,
    pub graphical_session: bool,
    pub wayland: bool,
    pub x11: bool,
    pub has_wl_clipboard: bool,
    pub has_xclip: bool,
    pub has_xsel: bool,
    pub has_virtual_display_runtime: bool,
    pub virtual_display_runtimes: Vec<String>,

    // Daemon / persistence signals
    pub daemon_service_path: Option<String>,
}

/// Pure synthesis core: turns a [`LinuxSetupProbe`] into a categorized [`SetupReport`]
/// with honest impact explanations, exact OS-native commands, and declarative snippets.
pub fn synthesize_linux_setup(probe: &LinuxSetupProbe) -> SetupReport {
    let os_family = if probe.os_family.trim().is_empty() {
        "linux".to_owned()
    } else {
        probe.os_family.clone()
    };
    let elev = if probe.caller_elevated {
        String::new()
    } else {
        probe.elevation_tool.trim().to_owned()
    };
    let exe_path = if probe.exe_path.trim().is_empty() {
        "/usr/local/bin/s2".to_owned()
    } else {
        probe.exe_path.trim().to_owned()
    };

    let mut items = Vec::with_capacity(6);

    // 1. Network & Fleet Discovery (firewall in priority order)
    items.push(build_firewall_item(probe, &elev));

    // 2. Privileges & Deep Visibility
    items.push(build_service_control_item(probe, &elev));
    items.push(build_socket_pids_item(probe, &elev, &exe_path));
    if probe.console_vcsa_present {
        items.push(build_tty_console_item(probe, &elev));
    }

    // 3. Media & Desktop Enhancements
    items.push(build_ffmpeg_item(probe, &elev));
    if probe.graphical_session {
        items.push(build_clipboard_item(probe, &elev));
    } else if !probe.has_virtual_display_runtime {
        items.push(build_virtual_display_item(probe, &elev));
    }

    // 4. Daemon & Autostart
    items.push(build_daemon_item(probe, &elev, &exe_path));

    SetupReport::from_items(
        probe.host.clone(),
        os_family,
        probe.distro.clone(),
        probe.init_system.clone(),
        probe.adapter_id.clone(),
        probe.caller.clone(),
        probe.caller_elevated,
        items,
    )
}

/// Runs bounded, non-blocking, read-only probes on a live Linux host and synthesizes a [`SetupReport`].
pub fn collect_linux_setup(
    info: &AdapterInfo,
    facts: &HostFacts,
    init_name: &str,
) -> SetupReport {
    let os_release_raw = fs::read_to_string("/etc/os-release")
        .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    let (os_release_id, os_release_id_like) = parse_os_release_ids(&os_release_raw);
    let is_ostree = Path::new("/run/ostree-booted").exists();

    let caller_elevated = info.elevation.is_privileged();
    let elevation_tool = if caller_elevated {
        String::new()
    } else if command_in_path("sudo") {
        "sudo".to_owned()
    } else if command_in_path("doas") {
        "doas".to_owned()
    } else if command_in_path("su") {
        "su".to_owned()
    } else {
        String::new()
    };

    let proc_status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let has_cap_dac_read_search =
        parse_proc_status_cap_eff(&proc_status).is_some_and(has_cap_dac_read_search_bit);
    let etc_group = fs::read_to_string("/etc/group").unwrap_or_default();
    let caller_in_tty_group = parse_tty_group_membership(&proc_status, &etc_group);
    let console_probe =
        crate::console::probe_console_availability(Path::new("/dev"), Path::new("/sys"));
    let console_vcsa_present = console_probe.present;
    let console_vcsa_readable = console_probe.readable;

    let has_setcap = command_in_path("setcap")
        || Path::new("/sbin/setcap").is_file()
        || Path::new("/usr/sbin/setcap").is_file();

    let exe_path = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/bin/s2".to_owned());

    // Priority 1: NixOS firewall
    let is_nixos = Path::new("/etc/NIXOS").exists()
        || facts.os_version.to_ascii_lowercase().contains("nixos")
        || os_release_id.eq_ignore_ascii_case("nixos");

    let mut nixos_firewall_active = false;
    let mut nixos_config_exists = false;
    let mut nixos_firewall_disabled = false;
    let mut nixos_allow_7722 = false;
    let mut nixos_allow_5353 = false;

    if is_nixos {
        nixos_config_exists = Path::new("/etc/nixos/configuration.nix").exists();
        if init_name == "systemd"
            && command_in_path("systemctl")
            && let Some(out) = run_probe_cmd("systemctl", &["is-active", "firewall.service"])
        {
            nixos_firewall_active = out.trim() == "active";
        }
        if let Ok(cfg) = fs::read_to_string("/etc/nixos/configuration.nix") {
            let parsed = parse_nixos_config_ports(&cfg);
            nixos_allow_7722 = parsed.allow_7722;
            nixos_allow_5353 = parsed.allow_5353;
            nixos_firewall_disabled = parsed.firewall_disabled;
        }
        if (!nixos_allow_7722 || !nixos_allow_5353)
            && caller_elevated
            && command_in_path("nft")
            && let Some(ruleset) = run_probe_cmd("nft", &["list", "ruleset"])
        {
            let (nft_7722, nft_5353) = parse_nft_ruleset_ports(&ruleset);
            nixos_allow_7722 |= nft_7722;
            nixos_allow_5353 |= nft_5353;
        }
    }

    // Priority 2: ufw (only needed when NixOS declarative firewall is not active)
    let nixos_handled = is_nixos && (nixos_firewall_active || nixos_config_exists);
    let mut ufw_active = false;
    let mut ufw_allow_7722 = false;
    let mut ufw_allow_5353 = false;

    if !nixos_handled {
        if let Ok(conf) = fs::read_to_string("/etc/ufw/ufw.conf") {
            ufw_active = parse_ufw_conf_enabled(&conf);
        }
        if let Some(ufw_bin) = find_bin(&["ufw", "/usr/sbin/ufw", "/sbin/ufw"])
            && (ufw_active || caller_elevated)
            && let Some(status_out) = run_probe_cmd(ufw_bin, &["status"])
        {
            let (st_active, st_7722, st_5353) = parse_ufw_status(&status_out);
            ufw_active |= st_active;
            ufw_allow_7722 |= st_7722;
            ufw_allow_5353 |= st_5353;
        }
        if ufw_active
            && (!ufw_allow_7722 || !ufw_allow_5353)
            && let Ok(rules) = fs::read_to_string("/etc/ufw/user.rules")
        {
            let (r_7722, r_5353) = parse_ufw_user_rules(&rules);
            ufw_allow_7722 |= r_7722;
            ufw_allow_5353 |= r_5353;
        }
    }

    // Priority 3: firewalld
    let mut firewalld_running = false;
    let mut firewalld_allow_7722 = false;
    let mut firewalld_allow_5353 = false;

    if !nixos_handled && !ufw_active && command_in_path("firewall-cmd") {
        if let Some(state_out) = run_probe_cmd("firewall-cmd", &["--state"]) {
            firewalld_running = state_out.trim() == "running";
        }
        if firewalld_running {
            if let Some(ports_out) = run_probe_cmd("firewall-cmd", &["--list-ports"]) {
                let (p_7722, p_5353) = parse_firewalld_ports(&ports_out);
                firewalld_allow_7722 |= p_7722;
                firewalld_allow_5353 |= p_5353;
            }
            if !firewalld_allow_5353
                && let Some(svc_out) = run_probe_cmd("firewall-cmd", &["--list-services"])
                && svc_out.split_whitespace().any(|s| s == "mdns")
            {
                firewalld_allow_5353 = true;
            }
        }
    }

    // Media & desktop session detection
    let has_ffmpeg = command_in_path("ffmpeg");
    let (wayland_disp, x11_disp, _) = crate::desktop::detect_display_env();
    let wayland = wayland_disp.is_some();
    let x11 = x11_disp.is_some();
    let graphical_session = wayland || x11 || non_empty_env("XDG_CURRENT_DESKTOP").is_some();

    let (has_wl_clipboard, has_xclip, has_xsel) = if graphical_session {
        (
            command_in_path("wl-copy") && command_in_path("wl-paste"),
            command_in_path("xclip"),
            command_in_path("xsel"),
        )
    } else {
        (false, false, false)
    };

    let vd_probe = crate::desktop::probe_live_virtual_display_runtimes();
    let has_virtual_display_runtime = vd_probe.available;
    let virtual_display_runtimes = vd_probe.detected_runtimes;

    // Daemon / autostart service unit presence
    let daemon_service_path = detect_daemon_service_path();

    let probe = LinuxSetupProbe {
        host: facts.hostname.clone(),
        os_family: facts.os_family.clone(),
        distro: facts.os_version.clone(),
        os_release_id,
        os_release_id_like,
        is_ostree,
        init_system: init_name.to_owned(),
        adapter_id: info.adapter_id.clone(),
        caller: info.caller_user.clone(),
        caller_elevated,
        elevation_tool,
        is_nixos,
        nixos_firewall_active,
        nixos_config_exists,
        nixos_firewall_disabled,
        nixos_allow_7722,
        nixos_allow_5353,
        ufw_active,
        ufw_allow_7722,
        ufw_allow_5353,
        firewalld_running,
        firewalld_allow_7722,
        firewalld_allow_5353,
        has_cap_dac_read_search,
        has_setcap,
        exe_path,
        console_vcsa_present,
        console_vcsa_readable,
        caller_in_tty_group,
        has_ffmpeg,
        graphical_session,
        wayland,
        x11,
        has_wl_clipboard,
        has_xclip,
        has_xsel,
        has_virtual_display_runtime,
        virtual_display_runtimes,
        daemon_service_path,
    };

    synthesize_linux_setup(&probe)
}

// ============================================================================
// ITEM BUILDERS
// ============================================================================

fn build_firewall_item(probe: &LinuxSetupProbe, elev: &str) -> SetupCheckItem {
    let impact_without = "Local CLI and localhost web console work normally.".to_owned();
    let unlocks = "LAN mDNS discovery (5353/udp) and remote `s2 peer.inventory` fleet queries (7722/tcp).".to_owned();

    // Priority 1: NixOS declarative firewall
    let is_nixos_host = probe.is_nixos
        || probe.distro.to_ascii_lowercase().contains("nixos")
        || probe.os_release_id.eq_ignore_ascii_case("nixos");

    if is_nixos_host && (probe.nixos_firewall_active || probe.nixos_config_exists) {
        if probe.nixos_firewall_disabled && !probe.nixos_firewall_active {
            return SetupCheckItem {
                id: "firewall.nixos".to_owned(),
                category: SetupCategory::network_fleet,
                title: "Open fleet ports in NixOS firewall".to_owned(),
                status: SetupItemStatus::satisfied,
                requires_elevation: false,
                elevation_tool: String::new(),
                impact_without,
                unlocks,
                detected_detail: "NixOS firewall is disabled (`networking.firewall.enable = false`)."
                    .to_owned(),
                native_commands: Vec::new(),
                config_snippet: None,
                auto_applicable: false,
            };
        }

        if probe.nixos_allow_7722 && probe.nixos_allow_5353 {
            return SetupCheckItem {
                id: "firewall.nixos".to_owned(),
                category: SetupCategory::network_fleet,
                title: "Open fleet ports in NixOS firewall".to_owned(),
                status: SetupItemStatus::satisfied,
                requires_elevation: false,
                elevation_tool: String::new(),
                impact_without,
                unlocks,
                detected_detail: format!(
                    "NixOS firewall configuration allows {FLEET_TCP_PORT}/tcp and {FLEET_MDNS_UDP_PORT}/udp."
                ),
                native_commands: Vec::new(),
                config_snippet: None,
                auto_applicable: false,
            };
        }

        let missing = format_missing_ports(probe.nixos_allow_7722, probe.nixos_allow_5353);
        let detail = if probe.nixos_firewall_active {
            format!("NixOS `firewall.service` is active; missing allowed port(s): {missing}.")
        } else {
            format!("NixOS configuration detected; missing allowed port(s) in `/etc/nixos/configuration.nix`: {missing}.")
        };

        let snippet = "\
# /etc/nixos/configuration.nix
networking.firewall.allowedTCPPorts = [ 7722 ];
networking.firewall.allowedUDPPorts = [ 5353 ];"
            .to_owned();

        return SetupCheckItem {
            id: "firewall.nixos".to_owned(),
            category: SetupCategory::network_fleet,
            title: "Open fleet ports in NixOS firewall".to_owned(),
            status: SetupItemStatus::manual_declarative,
            requires_elevation: true,
            elevation_tool: elev.to_owned(),
            impact_without,
            unlocks,
            detected_detail: detail,
            native_commands: vec![elevated_cmd(elev, "nixos-rebuild switch")],
            config_snippet: Some(snippet),
            auto_applicable: false,
        };
    }

    // Priority 2: ufw
    if probe.ufw_active {
        if probe.ufw_allow_7722 && probe.ufw_allow_5353 {
            return SetupCheckItem {
                id: "firewall.ufw".to_owned(),
                category: SetupCategory::network_fleet,
                title: "Allow fleet ports in UFW".to_owned(),
                status: SetupItemStatus::satisfied,
                requires_elevation: false,
                elevation_tool: String::new(),
                impact_without,
                unlocks,
                detected_detail: format!(
                    "UFW is active and allows {FLEET_TCP_PORT}/tcp and {FLEET_MDNS_UDP_PORT}/udp."
                ),
                native_commands: Vec::new(),
                config_snippet: None,
                auto_applicable: false,
            };
        }

        let missing = format_missing_ports(probe.ufw_allow_7722, probe.ufw_allow_5353);
        let mut cmds = Vec::new();
        if !probe.ufw_allow_7722 {
            cmds.push(elevated_cmd(elev, "ufw allow 7722/tcp"));
        }
        if !probe.ufw_allow_5353 {
            cmds.push(elevated_cmd(elev, "ufw allow 5353/udp"));
        }

        return SetupCheckItem {
            id: "firewall.ufw".to_owned(),
            category: SetupCategory::network_fleet,
            title: "Allow fleet ports in UFW".to_owned(),
            status: SetupItemStatus::action_needed,
            requires_elevation: true,
            elevation_tool: elev.to_owned(),
            impact_without,
            unlocks,
            detected_detail: format!("UFW is active; missing allow rule(s) for {missing}."),
            native_commands: cmds,
            config_snippet: None,
            auto_applicable: true,
        };
    }

    // Priority 3: firewalld
    if probe.firewalld_running {
        if probe.firewalld_allow_7722 && probe.firewalld_allow_5353 {
            return SetupCheckItem {
                id: "firewall.firewalld".to_owned(),
                category: SetupCategory::network_fleet,
                title: "Allow fleet ports in firewalld".to_owned(),
                status: SetupItemStatus::satisfied,
                requires_elevation: false,
                elevation_tool: String::new(),
                impact_without,
                unlocks,
                detected_detail: format!(
                    "firewalld is running and allows {FLEET_TCP_PORT}/tcp and {FLEET_MDNS_UDP_PORT}/udp."
                ),
                native_commands: Vec::new(),
                config_snippet: None,
                auto_applicable: false,
            };
        }

        let missing = format_missing_ports(probe.firewalld_allow_7722, probe.firewalld_allow_5353);
        let add_cmd = match (probe.firewalld_allow_7722, probe.firewalld_allow_5353) {
            (false, false) => {
                "firewall-cmd --permanent --add-port=7722/tcp --add-port=5353/udp"
            }
            (false, true) => "firewall-cmd --permanent --add-port=7722/tcp",
            (true, false) => "firewall-cmd --permanent --add-port=5353/udp",
            (true, true) => unreachable!(),
        };

        return SetupCheckItem {
            id: "firewall.firewalld".to_owned(),
            category: SetupCategory::network_fleet,
            title: "Allow fleet ports in firewalld".to_owned(),
            status: SetupItemStatus::action_needed,
            requires_elevation: true,
            elevation_tool: elev.to_owned(),
            impact_without,
            unlocks,
            detected_detail: format!("firewalld is running; missing port(s): {missing}."),
            native_commands: vec![
                elevated_cmd(elev, add_cmd),
                elevated_cmd(elev, "firewall-cmd --reload"),
            ],
            config_snippet: None,
            auto_applicable: true,
        };
    }

    // Priority 4: None / Open
    SetupCheckItem {
        id: "firewall.host".to_owned(),
        category: SetupCategory::network_fleet,
        title: "Host firewall fleet ports".to_owned(),
        status: SetupItemStatus::satisfied,
        requires_elevation: false,
        elevation_tool: String::new(),
        impact_without,
        unlocks,
        detected_detail: "No active host firewall blocking 7722/tcp or 5353/udp.".to_owned(),
        native_commands: Vec::new(),
        config_snippet: None,
        auto_applicable: false,
    }
}

fn build_service_control_item(probe: &LinuxSetupProbe, elev: &str) -> SetupCheckItem {
    let impact_without = "All read-only inspection (`s2 this`, `s2 doctor`, `s2 service.inventory`, `--dry-run` mutation plans) works unprivileged.".to_owned();
    let unlocks = "Live service lifecycle mutations (`start`/`stop`/`restart`/`enable`/`disable`).".to_owned();

    if probe.caller_elevated {
        SetupCheckItem {
            id: "privileges.service_control".to_owned(),
            category: SetupCategory::privileges,
            title: "Service lifecycle mutation privileges".to_owned(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without,
            unlocks,
            detected_detail: format!(
                "Caller `{}` is elevated; live service control is available.",
                probe.caller
            ),
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        }
    } else {
        let detail = if elev.is_empty() {
            format!("Running unprivileged as `{}`.", probe.caller)
        } else {
            format!(
                "Running unprivileged as `{}`; `{elev}` is available for live service mutations.",
                probe.caller
            )
        };
        SetupCheckItem {
            id: "privileges.service_control".to_owned(),
            category: SetupCategory::privileges,
            title: "Service lifecycle mutation privileges".to_owned(),
            status: SetupItemStatus::optional,
            requires_elevation: true,
            elevation_tool: elev.to_owned(),
            impact_without,
            unlocks,
            detected_detail: detail,
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        }
    }
}

fn build_socket_pids_item(probe: &LinuxSetupProbe, elev: &str, exe_path: &str) -> SetupCheckItem {
    let impact_without = "Listening ports, addresses, and exposure scope work unprivileged; root-owned sockets show `unprivileged` instead of PID.".to_owned();
    let unlocks = "Exact PID and process attribution for root-owned sockets without running as root.".to_owned();

    if probe.caller_elevated || probe.has_cap_dac_read_search {
        let detail = if probe.has_cap_dac_read_search {
            "CAP_DAC_READ_SEARCH (CapEff bit 2) is active; full socket PID attribution is available."
                .to_owned()
        } else {
            "Running elevated; full root-owned socket PID attribution is available.".to_owned()
        };
        return SetupCheckItem {
            id: "privileges.socket_pids".to_owned(),
            category: SetupCategory::privileges,
            title: "Root-owned socket PID attribution (CAP_DAC_READ_SEARCH)".to_owned(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without,
            unlocks,
            detected_detail: detail,
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        };
    }

    let is_nix_store = exe_path.starts_with("/nix/store/") || exe_path == "/nix/store";
    let auto_applicable = probe.has_setcap && !is_nix_store;
    let setcap_cmd = elevated_cmd(elev, &format!("setcap cap_dac_read_search+ep {exe_path}"));

    let detail = if is_nix_store {
        "CAP_DAC_READ_SEARCH is not set; binary is in read-only `/nix/store` (cannot mutate via `setcap` directly).".to_owned()
    } else if !probe.has_setcap {
        "CAP_DAC_READ_SEARCH is not set (`setcap` was not found in PATH).".to_owned()
    } else {
        "CAP_DAC_READ_SEARCH is not set on the `s2` binary.".to_owned()
    };

    let config_snippet = if is_nix_store {
        Some(
            "\
# /etc/nixos/configuration.nix
security.wrappers.s2 = {
  owner = \"root\";
  group = \"root\";
  capabilities = \"cap_dac_read_search+ep\";
  source = \"${pkgs.s2}/bin/s2\";
};"
            .to_owned(),
        )
    } else {
        None
    };

    SetupCheckItem {
        id: "privileges.socket_pids".to_owned(),
        category: SetupCategory::privileges,
        title: "Root-owned socket PID attribution (CAP_DAC_READ_SEARCH)".to_owned(),
        status: SetupItemStatus::optional,
        requires_elevation: true,
        elevation_tool: elev.to_owned(),
        impact_without,
        unlocks,
        detected_detail: detail,
        native_commands: vec![setcap_cmd],
        config_snippet,
        auto_applicable,
    }
}

fn build_tty_console_item(probe: &LinuxSetupProbe, elev: &str) -> SetupCheckItem {
    let impact_without = "All host telemetry, services, and `s2 console.vts` discovery work; reading live virtual console text via `s2 console` returns permission_denied.".to_owned();
    let unlocks = "Live text-mode virtual console capture (`s2 console`, `s2 console/tty1`, `s2 watch console`) with Unicode and 16-color ANSI output.".to_owned();

    if probe.caller_elevated || probe.console_vcsa_readable || probe.caller_in_tty_group {
        let detail = if probe.caller_elevated {
            "Running elevated; `/dev/vcsa*` virtual console buffers are readable.".to_owned()
        } else if probe.console_vcsa_readable {
            "Caller can read `/dev/vcsa*` virtual console buffers.".to_owned()
        } else {
            "Caller belongs to the `tty` group for `/dev/vcsa*` virtual console access.".to_owned()
        };
        return SetupCheckItem {
            id: crate::console::CONSOLE_SETUP_ITEM_ID.to_owned(),
            category: SetupCategory::privileges,
            title: "Read kernel virtual console buffers (/dev/vcsa*, /dev/vcsu*)".to_owned(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without,
            unlocks,
            detected_detail: detail,
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        };
    }

    let user = if probe.caller.trim().is_empty() {
        "$USER"
    } else {
        probe.caller.trim()
    };

    match classify_distro(probe) {
        DistroFamily::NixOs => {
            let snippet = format!(
                "# /etc/nixos/configuration.nix\nusers.users.{user}.extraGroups = [ \"tty\" ];"
            );
            SetupCheckItem {
                id: crate::console::CONSOLE_SETUP_ITEM_ID.to_owned(),
                category: SetupCategory::privileges,
                title: "Read kernel virtual console buffers (/dev/vcsa*, /dev/vcsu*)".to_owned(),
                status: SetupItemStatus::manual_declarative,
                requires_elevation: true,
                elevation_tool: elev.to_owned(),
                impact_without,
                unlocks,
                detected_detail: format!(
                    "Kernel virtual consoles (`/dev/vcsa*`) are present, but `{user}` lacks `tty` group read permission."
                ),
                native_commands: vec![elevated_cmd(elev, "nixos-rebuild switch")],
                config_snippet: Some(snippet),
                auto_applicable: false,
            }
        }
        DistroFamily::Alpine => SetupCheckItem {
            id: crate::console::CONSOLE_SETUP_ITEM_ID.to_owned(),
            category: SetupCategory::privileges,
            title: "Read kernel virtual console buffers (/dev/vcsa*, /dev/vcsu*)".to_owned(),
            status: SetupItemStatus::action_needed,
            requires_elevation: true,
            elevation_tool: elev.to_owned(),
            impact_without,
            unlocks,
            detected_detail: format!(
                "Kernel virtual consoles (`/dev/vcsa*`) are present, but `{user}` lacks `tty` group read permission (re-login or restart `s2` after adding)."
            ),
            native_commands: vec![elevated_cmd(elev, &format!("addgroup {user} tty"))],
            config_snippet: None,
            auto_applicable: false,
        },
        _ => SetupCheckItem {
            id: crate::console::CONSOLE_SETUP_ITEM_ID.to_owned(),
            category: SetupCategory::privileges,
            title: "Read kernel virtual console buffers (/dev/vcsa*, /dev/vcsu*)".to_owned(),
            status: SetupItemStatus::action_needed,
            requires_elevation: true,
            elevation_tool: elev.to_owned(),
            impact_without,
            unlocks,
            detected_detail: format!(
                "Kernel virtual consoles (`/dev/vcsa*`) are present, but `{user}` lacks `tty` group read permission (re-login or restart `s2` after adding)."
            ),
            native_commands: vec![elevated_cmd(elev, &format!("usermod -aG tty {user}"))],
            config_snippet: None,
            auto_applicable: false,
        },
    }
}

fn build_ffmpeg_item(probe: &LinuxSetupProbe, elev: &str) -> SetupCheckItem {
    let impact_without =
        "Pure-Rust PNG, MJPEG, and WAV pipelines work in-process with zero external tools."
            .to_owned();
    let unlocks =
        "Hardware/software H.264, AAC, MP3, and MKV/MP4 transcoding (`as mp4`, `as aac`, `as mp3`)."
            .to_owned();

    if probe.has_ffmpeg {
        return SetupCheckItem {
            id: "media.ffmpeg".to_owned(),
            category: SetupCategory::media_desktop,
            title: "Install ffmpeg for H.264/AAC/MP3 media transcoding".to_owned(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without,
            unlocks,
            detected_detail: "ffmpeg found in PATH.".to_owned(),
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        };
    }

    let (requires_elevation, native_commands, config_snippet) =
        distro_package_install(probe, elev, "ffmpeg", "pkgs.ffmpeg");

    SetupCheckItem {
        id: "media.ffmpeg".to_owned(),
        category: SetupCategory::media_desktop,
        title: "Install ffmpeg for H.264/AAC/MP3 media transcoding".to_owned(),
        status: SetupItemStatus::optional,
        requires_elevation,
        elevation_tool: if requires_elevation {
            elev.to_owned()
        } else {
            String::new()
        },
        impact_without,
        unlocks,
        detected_detail: "ffmpeg not found in PATH.".to_owned(),
        native_commands,
        config_snippet,
        auto_applicable: false,
    }
}

fn build_clipboard_item(probe: &LinuxSetupProbe, elev: &str) -> SetupCheckItem {
    let impact_without =
        "All host telemetry, display capture, and audio capabilities work without clipboard CLI helpers."
            .to_owned();
    let unlocks = "Live read/write access to `system.clipboard`.".to_owned();

    let satisfied = (probe.wayland && probe.has_wl_clipboard)
        || (probe.x11 && (probe.has_xclip || probe.has_xsel))
        || (!probe.wayland && !probe.x11 && (probe.has_wl_clipboard || probe.has_xclip || probe.has_xsel));

    if satisfied {
        let tool = if probe.wayland && probe.has_wl_clipboard {
            "wl-clipboard (`wl-copy`/`wl-paste`)"
        } else if probe.has_xclip {
            "`xclip`"
        } else {
            "`xsel`"
        };
        return SetupCheckItem {
            id: "desktop.clipboard".to_owned(),
            category: SetupCategory::media_desktop,
            title: "Desktop clipboard helper (wl-copy / xclip)".to_owned(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without,
            unlocks,
            detected_detail: format!("Graphical session active with {tool} available."),
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        };
    }

    let (pkg, nix_pkg, session_label) = if probe.wayland {
        ("wl-clipboard", "pkgs.wl-clipboard", "Wayland")
    } else {
        ("xclip", "pkgs.xclip", "X11")
    };
    let (requires_elevation, native_commands, config_snippet) =
        distro_package_install(probe, elev, pkg, nix_pkg);

    SetupCheckItem {
        id: "desktop.clipboard".to_owned(),
        category: SetupCategory::media_desktop,
        title: "Desktop clipboard helper (wl-copy / xclip)".to_owned(),
        status: SetupItemStatus::optional,
        requires_elevation,
        elevation_tool: if requires_elevation {
            elev.to_owned()
        } else {
            String::new()
        },
        impact_without,
        unlocks,
        detected_detail: format!(
            "{session_label} graphical session detected, but neither `wl-copy`/`wl-paste` nor `xclip` is installed."
        ),
        native_commands,
        config_snippet,
        auto_applicable: false,
    }
}

fn build_virtual_display_item(probe: &LinuxSetupProbe, elev: &str) -> SetupCheckItem {
    let impact_without = "All host telemetry, CLI queries, and text-mode virtual consoles (`system.console`) work normally on headless hosts.".to_owned();
    let unlocks = "Demand-activated headless graphical virtual display (`system.display.virtual`, 0% idle load) via `weston`, `cage`, `sway`, or `Xvfb`.".to_owned();

    let (requires_elevation, native_commands, config_snippet) = match classify_distro(probe) {
        DistroFamily::NixOs => (
            true,
            vec![elevated_cmd(elev, "nixos-rebuild switch")],
            Some(
                "\
# /etc/nixos/configuration.nix
environment.systemPackages = [ pkgs.weston ]; # lightweight headless Wayland (or pkgs.xorg.xorgserver for Xvfb)"
                    .to_owned(),
            ),
        ),
        DistroFamily::Alpine => (
            true,
            vec![elevated_cmd(elev, "apk add weston")],
            Some("# Alternative lightweight X11 headless runtime: apk add xvfb-run".to_owned()),
        ),
        DistroFamily::DebianUbuntu => (
            true,
            vec![elevated_cmd(elev, "apt install -y weston")],
            Some("# Alternative lightweight X11 headless runtime: apt install -y xvfb".to_owned()),
        ),
        DistroFamily::Arch => (
            true,
            vec![elevated_cmd(elev, "pacman -S --noconfirm weston")],
            Some("# Alternative lightweight X11 headless runtime: pacman -S --noconfirm xorg-server-xvfb".to_owned()),
        ),
        DistroFamily::FedoraOstree => (
            true,
            vec![elevated_cmd(elev, "rpm-ostree install weston")],
            Some("# Alternative lightweight X11 headless runtime: rpm-ostree install xorg-x11-server-Xvfb".to_owned()),
        ),
        DistroFamily::FedoraRhel => (
            true,
            vec![elevated_cmd(elev, "dnf install -y weston")],
            Some("# Alternative lightweight X11 headless runtime: dnf install -y xorg-x11-server-Xvfb".to_owned()),
        ),
        DistroFamily::OpenSuse => (
            true,
            vec![elevated_cmd(elev, "zypper install -y weston")],
            Some("# Alternative lightweight X11 headless runtime: zypper install -y xorg-x11-server-extra".to_owned()),
        ),
        DistroFamily::Void => (
            true,
            vec![elevated_cmd(elev, "xbps-install -Sy weston")],
            Some("# Alternative lightweight X11 headless runtime: xbps-install -Sy xorg-server-xvfb".to_owned()),
        ),
        DistroFamily::Unknown => (false, Vec::new(), None),
    };

    SetupCheckItem {
        id: crate::desktop::VIRTUAL_DISPLAY_SETUP_ITEM_ID.to_owned(),
        category: SetupCategory::media_desktop,
        title: "Install headless virtual display runtime (weston / Xvfb)".to_owned(),
        status: SetupItemStatus::optional,
        requires_elevation,
        elevation_tool: if requires_elevation {
            elev.to_owned()
        } else {
            String::new()
        },
        impact_without,
        unlocks,
        detected_detail: "Host is headless (no active Wayland/X11 session) and no virtual display runtime (`weston`, `cage`, `sway`, `Xvfb`) was found in PATH.".to_owned(),
        native_commands,
        config_snippet,
        auto_applicable: false,
    }
}

fn build_daemon_item(probe: &LinuxSetupProbe, elev: &str, exe_path: &str) -> SetupCheckItem {
    let impact_without =
        "On-demand CLI queries and foreground `s2 serve` sessions work without a background service."
            .to_owned();
    let unlocks =
        "Always-on background HTTP/MCP server and continuous LAN fleet presence across reboots."
            .to_owned();

    if let Some(ref path) = probe.daemon_service_path {
        return SetupCheckItem {
            id: "daemon.service".to_owned(),
            category: SetupCategory::daemon,
            title: "Persistent S² background service".to_owned(),
            status: SetupItemStatus::satisfied,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without,
            unlocks,
            detected_detail: format!("Service definition found at `{path}`."),
            native_commands: Vec::new(),
            config_snippet: None,
            auto_applicable: false,
        };
    }

    match probe.init_system.to_ascii_lowercase().as_str() {
        "openrc" => {
            let snippet = format!(
                "\
# /etc/init.d/s2
#!/sbin/openrc-run
name=\"s2\"
description=\"S2 Semantic Substrate daemon\"
supervisor=\"supervise-daemon\"
command=\"{exe_path}\"
command_args=\"serve --bind 0.0.0.0:7722\"

depend() {{
    need net
    after firewall
}}"
            );
            SetupCheckItem {
                id: "daemon.service".to_owned(),
                category: SetupCategory::daemon,
                title: "Install OpenRC service for persistent S² daemon".to_owned(),
                status: SetupItemStatus::optional,
                requires_elevation: true,
                elevation_tool: elev.to_owned(),
                impact_without,
                unlocks,
                detected_detail: "No `/etc/init.d/s2` OpenRC service script installed.".to_owned(),
                native_commands: vec![
                    elevated_cmd(elev, "chmod +x /etc/init.d/s2"),
                    elevated_cmd(elev, "rc-update add s2 default"),
                    elevated_cmd(elev, "rc-service s2 start"),
                ],
                config_snippet: Some(snippet),
                auto_applicable: false,
            }
        }
        "runit" => {
            let snippet = format!(
                "\
# /etc/sv/s2/run
#!/bin/sh
exec 2>&1
exec {exe_path} serve --bind 0.0.0.0:7722"
            );
            SetupCheckItem {
                id: "daemon.service".to_owned(),
                category: SetupCategory::daemon,
                title: "Install runit service for persistent S² daemon".to_owned(),
                status: SetupItemStatus::optional,
                requires_elevation: true,
                elevation_tool: elev.to_owned(),
                impact_without,
                unlocks,
                detected_detail: "No `/var/service/s2` or `/etc/sv/s2/run` runit service installed."
                    .to_owned(),
                native_commands: vec![
                    elevated_cmd(elev, "chmod +x /etc/sv/s2/run"),
                    elevated_cmd(elev, "ln -s /etc/sv/s2 /var/service/s2"),
                ],
                config_snippet: Some(snippet),
                auto_applicable: false,
            }
        }
        "systemd" => {
            let snippet = format!(
                "\
# ~/.config/systemd/user/s2.service
[Unit]
Description=S2 Semantic Substrate Daemon
After=network-online.target

[Service]
ExecStart={exe_path} serve --bind 0.0.0.0:7722
Restart=on-failure
RestartSec=3

[Install]
WantedBy=default.target"
            );
            SetupCheckItem {
                id: "daemon.service".to_owned(),
                category: SetupCategory::daemon,
                title: "Install systemd user unit for persistent S² daemon".to_owned(),
                status: SetupItemStatus::optional,
                requires_elevation: false,
                elevation_tool: String::new(),
                impact_without,
                unlocks,
                detected_detail: "No systemd service unit found at `/etc/systemd/system/s2.service` or `~/.config/systemd/user/s2.service`.".to_owned(),
                native_commands: vec![
                    "systemctl --user daemon-reload".to_owned(),
                    "systemctl --user enable --now s2.service".to_owned(),
                ],
                config_snippet: Some(snippet),
                auto_applicable: false,
            }
        }
        _ => SetupCheckItem {
            id: "daemon.service".to_owned(),
            category: SetupCategory::daemon,
            title: "Configure persistent S² background service".to_owned(),
            status: SetupItemStatus::optional,
            requires_elevation: false,
            elevation_tool: String::new(),
            impact_without,
            unlocks,
            detected_detail: "No systemd, OpenRC, or runit service unit installed for S²."
                .to_owned(),
            native_commands: Vec::new(),
            config_snippet: Some(format!("{exe_path} serve --bind 0.0.0.0:7722")),
            auto_applicable: false,
        },
    }
}

// ============================================================================
// DISTRO PACKAGE & ELEVATION HELPERS
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DistroFamily {
    NixOs,
    Alpine,
    DebianUbuntu,
    Arch,
    FedoraOstree,
    FedoraRhel,
    OpenSuse,
    Void,
    Unknown,
}

fn classify_distro(probe: &LinuxSetupProbe) -> DistroFamily {
    let distro_low = probe.distro.to_ascii_lowercase();
    let id_low = probe.os_release_id.to_ascii_lowercase();
    let like_low = probe.os_release_id_like.to_ascii_lowercase();

    if probe.is_nixos || id_low == "nixos" || distro_low.contains("nixos") {
        return DistroFamily::NixOs;
    }
    if id_low == "alpine" || distro_low.contains("alpine") {
        return DistroFamily::Alpine;
    }
    if id_low == "void" || distro_low.contains("void") {
        return DistroFamily::Void;
    }
    if id_low == "ubuntu"
        || id_low == "debian"
        || id_low == "pop"
        || id_low == "linuxmint"
        || distro_low.contains("ubuntu")
        || distro_low.contains("debian")
        || distro_low.contains("pop!_os")
        || like_low.contains("debian")
        || like_low.contains("ubuntu")
    {
        return DistroFamily::DebianUbuntu;
    }
    if id_low == "arch"
        || id_low == "cachyos"
        || id_low == "manjaro"
        || id_low == "endeavouros"
        || distro_low.contains("arch")
        || distro_low.contains("cachyos")
        || distro_low.contains("manjaro")
        || like_low.contains("arch")
    {
        return DistroFamily::Arch;
    }
    if probe.is_ostree
        || distro_low.contains("bluefin")
        || distro_low.contains("silverblue")
        || distro_low.contains("kinoite")
        || distro_low.contains("bazzite")
        || distro_low.contains("aurora")
        || id_low == "bluefin"
        || id_low == "bazzite"
    {
        return DistroFamily::FedoraOstree;
    }
    if id_low == "fedora"
        || id_low == "rhel"
        || id_low == "centos"
        || id_low == "rocky"
        || id_low == "almalinux"
        || distro_low.contains("fedora")
        || distro_low.contains("red hat")
        || distro_low.contains("centos")
        || distro_low.contains("rocky")
        || like_low.contains("fedora")
        || like_low.contains("rhel")
    {
        return DistroFamily::FedoraRhel;
    }
    if id_low.contains("suse")
        || distro_low.contains("suse")
        || like_low.contains("suse")
    {
        return DistroFamily::OpenSuse;
    }

    DistroFamily::Unknown
}

fn distro_package_install(
    probe: &LinuxSetupProbe,
    elev: &str,
    pkg: &str,
    nix_pkg: &str,
) -> (bool, Vec<String>, Option<String>) {
    match classify_distro(probe) {
        DistroFamily::NixOs => (
            true,
            vec![elevated_cmd(elev, "nixos-rebuild switch")],
            Some(format!(
                "# /etc/nixos/configuration.nix\nenvironment.systemPackages = [ {nix_pkg} ];"
            )),
        ),
        DistroFamily::Alpine => (true, vec![elevated_cmd(elev, &format!("apk add {pkg}"))], None),
        DistroFamily::DebianUbuntu => (
            true,
            vec![elevated_cmd(elev, &format!("apt install -y {pkg}"))],
            None,
        ),
        DistroFamily::Arch => (
            true,
            vec![elevated_cmd(elev, &format!("pacman -S --noconfirm {pkg}"))],
            None,
        ),
        DistroFamily::FedoraOstree => (
            true,
            vec![elevated_cmd(elev, &format!("rpm-ostree install {pkg}"))],
            None,
        ),
        DistroFamily::FedoraRhel => (
            true,
            vec![elevated_cmd(elev, &format!("dnf install -y {pkg}"))],
            None,
        ),
        DistroFamily::OpenSuse => (
            true,
            vec![elevated_cmd(elev, &format!("zypper install -y {pkg}"))],
            None,
        ),
        DistroFamily::Void => (
            true,
            vec![elevated_cmd(elev, &format!("xbps-install -Sy {pkg}"))],
            None,
        ),
        DistroFamily::Unknown => (false, Vec::new(), None),
    }
}

fn elevated_cmd(elev: &str, cmd: &str) -> String {
    match elev.trim() {
        "" => cmd.to_owned(),
        "su" => format!("su -c \"{cmd}\""),
        tool => format!("{tool} {cmd}"),
    }
}

fn format_missing_ports(allow_7722: bool, allow_5353: bool) -> String {
    match (allow_7722, allow_5353) {
        (false, false) => format!("{FLEET_TCP_PORT}/tcp, {FLEET_MDNS_UDP_PORT}/udp"),
        (false, true) => format!("{FLEET_TCP_PORT}/tcp"),
        (true, false) => format!("{FLEET_MDNS_UDP_PORT}/udp"),
        (true, true) => "none".to_owned(),
    }
}

// ============================================================================
// PURE PARSERS (UNIT-TESTABLE ON BOTH WINDOWS AND LINUX)
// ============================================================================

/// Result of inspecting `/etc/nixos/configuration.nix` for S² fleet ports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NixosFirewallConfig {
    pub allow_7722: bool,
    pub allow_5353: bool,
    pub firewall_disabled: bool,
}

/// Parses `CapEff:` hexadecimal bitmask from `/proc/self/status`.
pub fn parse_proc_status_cap_eff(status_text: &str) -> Option<u64> {
    for line in status_text.lines() {
        if let Some(rest) = line.strip_prefix("CapEff:") {
            let hex = rest.trim();
            return u64::from_str_radix(hex, 16).ok();
        }
    }
    None
}

/// Returns `true` when Linux capability bit 2 (`CAP_DAC_READ_SEARCH`, `0x4`) is set in `CapEff`.
pub const fn has_cap_dac_read_search_bit(cap_eff: u64) -> bool {
    (cap_eff & 0x4) != 0
}

/// Returns `true` when the `tty` group's GID (from `/etc/group`) appears in the current process's
/// `Gid:` or `Groups:` lines in `/proc/self/status`.
pub fn parse_tty_group_membership(proc_status: &str, etc_group: &str) -> bool {
    let tty_gid = etc_group.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?.trim();
        if name != "tty" {
            return None;
        }
        let _passwd = fields.next()?;
        fields.next()?.trim().parse::<u32>().ok()
    });
    let Some(tty_gid) = tty_gid else {
        return false;
    };

    for line in proc_status.lines() {
        let rest = line
            .strip_prefix("Groups:")
            .or_else(|| line.strip_prefix("Gid:"));
        if let Some(values) = rest
            && values
                .split_whitespace()
                .filter_map(|tok| tok.parse::<u32>().ok())
                .any(|gid| gid == tty_gid)
        {
            return true;
        }
    }
    false
}

/// Parses `ID` and `ID_LIKE` from `/etc/os-release`.
pub fn parse_os_release_ids(content: &str) -> (String, String) {
    let mut id = String::new();
    let mut id_like = String::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let cleaned = v.trim().trim_matches('"').trim_matches('\'').to_owned();
        match k.trim() {
            "ID" => id = cleaned,
            "ID_LIKE" => id_like = cleaned,
            _ => {}
        }
    }
    (id, id_like)
}

/// Parses `/etc/nixos/configuration.nix` for `allowedTCPPorts` (`7722`), `allowedUDPPorts` (`5353`),
/// and `networking.firewall.enable = false`.
pub fn parse_nixos_config_ports(content: &str) -> NixosFirewallConfig {
    let stripped = strip_nix_comments(content);
    let compact: String = stripped.split_whitespace().collect::<Vec<_>>().join(" ");

    let firewall_disabled = compact.contains("networking.firewall.enable = false")
        || compact.contains("networking.firewall.enable=false");

    let tcp_ports = extract_nix_port_list(&stripped, "allowedTCPPorts");
    let udp_ports = extract_nix_port_list(&stripped, "allowedUDPPorts");

    let allow_7722 = tcp_ports.contains(&FLEET_TCP_PORT);
    let allow_5353 = udp_ports.contains(&FLEET_MDNS_UDP_PORT);

    NixosFirewallConfig {
        allow_7722,
        allow_5353,
        firewall_disabled,
    }
}

fn strip_nix_comments(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    for line in content.lines() {
        let mut in_quotes = false;
        let mut prev_escape = false;
        for ch in line.chars() {
            if ch == '"' && !prev_escape {
                in_quotes = !in_quotes;
            }
            if ch == '#' && !in_quotes {
                break;
            }
            prev_escape = ch == '\\' && !prev_escape;
            out.push(ch);
        }
        out.push('\n');
    }
    out
}

fn extract_nix_port_list(stripped: &str, attr_name: &str) -> Vec<u16> {
    let mut ports = Vec::new();
    let mut rest = stripped;
    while let Some(idx) = rest.find(attr_name) {
        let after_attr = &rest[idx + attr_name.len()..];
        let Some(eq_idx) = after_attr.find('=') else {
            break;
        };
        let after_eq = &after_attr[eq_idx + 1..];
        let trimmed = after_eq.trim_start();
        if let Some(after_bracket) = trimmed.strip_prefix('[')
            && let Some(end_bracket) = after_bracket.find(']')
        {
            let body = &after_bracket[..end_bracket];
            for tok in body.split(|c: char| !c.is_ascii_digit()) {
                if let Ok(port) = tok.parse::<u16>() {
                    ports.push(port);
                }
            }
            rest = &after_bracket[end_bracket + 1..];
        } else {
            rest = after_eq;
        }
    }
    ports
}

/// Parses `/etc/ufw/ufw.conf` for `ENABLED=yes`.
pub fn parse_ufw_conf_enabled(content: &str) -> bool {
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("ENABLED")
        {
            let val = v.trim().trim_matches('"').trim_matches('\'');
            return val.eq_ignore_ascii_case("yes") || val == "1";
        }
    }
    false
}

/// Parses `ufw status` stdout into `(active, allow_7722_tcp, allow_5353_udp)`.
pub fn parse_ufw_status(output: &str) -> (bool, bool, bool) {
    let mut active = false;
    let mut allow_7722 = false;
    let mut allow_5353 = false;

    for raw in output.lines() {
        let line = raw.trim();
        if line.to_ascii_lowercase().starts_with("status:") {
            if line.to_ascii_lowercase().contains("active")
                && !line.to_ascii_lowercase().contains("inactive")
            {
                active = true;
            }
            continue;
        }

        let upper = line.to_ascii_uppercase();
        if !upper.contains("ALLOW") {
            continue;
        }
        let Some(first_tok) = line.split_whitespace().next() else {
            continue;
        };
        let target = first_tok.to_ascii_lowercase();
        if target == "7722/tcp" || target == "7722" {
            allow_7722 = true;
        }
        if target == "5353/udp" || target == "5353" {
            allow_5353 = true;
        }
    }

    (active, allow_7722, allow_5353)
}

/// Parses `/etc/ufw/user.rules` for ACCEPT rules on `7722/tcp` and `5353/udp`.
pub fn parse_ufw_user_rules(content: &str) -> (bool, bool) {
    let mut allow_7722 = false;
    let mut allow_5353 = false;
    for raw in content.lines() {
        let line = raw.trim();
        if !line.contains("ufw-user-input") || !line.contains("-j ACCEPT") {
            continue;
        }
        if line.contains("-p tcp") && contains_dport(line, "7722") {
            allow_7722 = true;
        }
        if line.contains("-p udp") && contains_dport(line, "5353") {
            allow_5353 = true;
        }
    }
    (allow_7722, allow_5353)
}

fn contains_dport(line: &str, port: &str) -> bool {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    for pair in tokens.windows(2) {
        if pair[0] == "--dport" && pair[1] == port {
            return true;
        }
    }
    false
}

/// Parses `firewall-cmd --list-ports` stdout for `7722/tcp` and `5353/udp`.
pub fn parse_firewalld_ports(output: &str) -> (bool, bool) {
    let mut allow_7722 = false;
    let mut allow_5353 = false;
    for tok in output.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        if lower == "7722/tcp" {
            allow_7722 = true;
        } else if lower == "5353/udp" {
            allow_5353 = true;
        }
    }
    (allow_7722, allow_5353)
}

/// Parses `nft list ruleset` output for accepted `7722/tcp` and `5353/udp` input rules.
pub fn parse_nft_ruleset_ports(ruleset: &str) -> (bool, bool) {
    let mut allow_7722 = false;
    let mut allow_5353 = false;
    for raw in ruleset.lines() {
        let line = raw.trim().to_ascii_lowercase();
        if !line.contains("accept") {
            continue;
        }
        if line.contains("tcp dport") && contains_standalone_port(&line, "7722") {
            allow_7722 = true;
        }
        if line.contains("udp dport") && contains_standalone_port(&line, "5353") {
            allow_5353 = true;
        }
    }
    (allow_7722, allow_5353)
}

fn contains_standalone_port(line: &str, port: &str) -> bool {
    line.split(|c: char| !c.is_ascii_digit())
        .any(|tok| tok == port)
}

// ============================================================================
// LIVE PROBE HELPERS
// ============================================================================

fn run_probe_cmd(program: &str, args: &[&str]) -> Option<String> {
    let out =
        run_cmd_capture_bounded_with_env(program, args, &[], PROBE_TIMEOUT, MAX_PROBE_STDOUT_BYTES)
            .ok()?;
    if !out.success {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn find_bin<'a>(candidates: &[&'a str]) -> Option<&'a str> {
    for &cand in candidates {
        if cand.contains('/') {
            if Path::new(cand).is_file() {
                return Some(cand);
            }
        } else if command_in_path(cand) {
            return Some(cand);
        }
    }
    None
}

fn detect_daemon_service_path() -> Option<String> {
    if Path::new("/etc/systemd/system/s2.service").exists() {
        return Some("/etc/systemd/system/s2.service".to_owned());
    }
    if let Some(user_unit) = user_systemd_unit_path()
        && Path::new(&user_unit).exists()
    {
        return Some(user_unit);
    }
    if Path::new("/etc/init.d/s2").exists() {
        return Some("/etc/init.d/s2".to_owned());
    }
    if Path::new("/var/service/s2").exists() {
        return Some("/var/service/s2".to_owned());
    }
    if Path::new("/etc/sv/s2/run").exists() {
        return Some("/etc/sv/s2/run".to_owned());
    }
    None
}

fn user_systemd_unit_path() -> Option<String> {
    if let Some(xdg) = non_empty_env("XDG_CONFIG_HOME") {
        return Some(format!("{}/systemd/user/s2.service", xdg.trim_end_matches('/')));
    }
    let home = non_empty_env("HOME")?;
    Some(format!(
        "{}/.config/systemd/user/s2.service",
        home.trim_end_matches('/')
    ))
}

// ============================================================================
// UNIT TESTS (RUN CROSS-PLATFORM ON WINDOWS & LINUX)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn base_probe() -> LinuxSetupProbe {
        LinuxSetupProbe {
            host: "node-01".to_owned(),
            os_family: "linux".to_owned(),
            distro: "Ubuntu 24.04.2 LTS".to_owned(),
            os_release_id: "ubuntu".to_owned(),
            os_release_id_like: "debian".to_owned(),
            init_system: "systemd".to_owned(),
            adapter_id: "linux/procfs+sysfs+systemd".to_owned(),
            caller: "operator".to_owned(),
            caller_elevated: false,
            elevation_tool: "sudo".to_owned(),
            has_setcap: true,
            exe_path: "/usr/local/bin/s2".to_owned(),
            ..LinuxSetupProbe::default()
        }
    }

    #[test]
    fn nixos_declarative_firewall_missing_ports_and_configured_ports() {
        // Missing ports -> manual_declarative, ready_for_fleet == false
        let missing_probe = LinuxSetupProbe {
            distro: "NixOS 26.11 (Vicuna)".to_owned(),
            os_release_id: "nixos".to_owned(),
            os_release_id_like: String::new(),
            is_nixos: true,
            nixos_firewall_active: true,
            nixos_config_exists: true,
            nixos_allow_7722: false,
            nixos_allow_5353: false,
            exe_path: "/nix/store/abc123-s2-0.1.0/bin/s2".to_owned(),
            ..base_probe()
        };

        let report = synthesize_linux_setup(&missing_probe);
        assert!(report.ready_for_core);
        assert!(!report.ready_for_fleet);
        assert_eq!(report.manual_declarative_count, 1);

        let fw = report
            .items
            .iter()
            .find(|i| i.id == "firewall.nixos")
            .expect("firewall.nixos item");
        assert_eq!(fw.category, SetupCategory::network_fleet);
        assert_eq!(fw.status, SetupItemStatus::manual_declarative);
        assert!(fw.requires_elevation);
        assert_eq!(fw.elevation_tool, "sudo");
        assert!(!fw.auto_applicable);
        assert_eq!(fw.native_commands, vec!["sudo nixos-rebuild switch"]);
        let snippet = fw.config_snippet.as_deref().expect("nix config snippet");
        assert!(snippet.contains("networking.firewall.allowedTCPPorts = [ 7722 ];"));
        assert!(snippet.contains("networking.firewall.allowedUDPPorts = [ 5353 ];"));

        // Nix store binary cannot be auto-applied with setcap
        let cap = report
            .items
            .iter()
            .find(|i| i.id == "privileges.socket_pids")
            .expect("socket_pids");
        assert!(!cap.auto_applicable);

        // NixOS ffmpeg optional snippet
        let ffmpeg = report
            .items
            .iter()
            .find(|i| i.id == "media.ffmpeg")
            .expect("media.ffmpeg");
        assert_eq!(ffmpeg.status, SetupItemStatus::optional);
        assert!(
            ffmpeg
                .config_snippet
                .as_deref()
                .unwrap_or("")
                .contains("environment.systemPackages = [ pkgs.ffmpeg ];")
        );

        // Ports configured -> satisfied, ready_for_fleet == true
        let ok_probe = LinuxSetupProbe {
            nixos_allow_7722: true,
            nixos_allow_5353: true,
            ..missing_probe
        };
        let ok_report = synthesize_linux_setup(&ok_probe);
        assert!(ok_report.ready_for_fleet);
        assert_eq!(ok_report.manual_declarative_count, 0);
        let ok_fw = ok_report
            .items
            .iter()
            .find(|i| i.id == "firewall.nixos")
            .expect("firewall.nixos ok");
        assert_eq!(ok_fw.status, SetupItemStatus::satisfied);
        assert!(ok_fw.native_commands.is_empty());
        assert!(ok_fw.config_snippet.is_none());
    }

    #[test]
    fn ubuntu_ufw_active_reports_action_needed_and_auto_applicable() {
        let probe = LinuxSetupProbe {
            ufw_active: true,
            ufw_allow_7722: false,
            ufw_allow_5353: false,
            graphical_session: true,
            wayland: true,
            has_wl_clipboard: false,
            ..base_probe()
        };

        let report = synthesize_linux_setup(&probe);
        assert!(!report.ready_for_fleet);
        assert_eq!(report.action_needed_count, 1);

        let fw = report
            .items
            .iter()
            .find(|i| i.id == "firewall.ufw")
            .expect("firewall.ufw");
        assert_eq!(fw.status, SetupItemStatus::action_needed);
        assert!(fw.requires_elevation);
        assert!(fw.auto_applicable);
        assert_eq!(
            fw.native_commands,
            vec!["sudo ufw allow 7722/tcp", "sudo ufw allow 5353/udp"]
        );

        let ffmpeg = report
            .items
            .iter()
            .find(|i| i.id == "media.ffmpeg")
            .expect("media.ffmpeg");
        assert_eq!(ffmpeg.native_commands, vec!["sudo apt install -y ffmpeg"]);

        let clip = report
            .items
            .iter()
            .find(|i| i.id == "desktop.clipboard")
            .expect("desktop.clipboard");
        assert_eq!(clip.status, SetupItemStatus::optional);
        assert_eq!(
            clip.native_commands,
            vec!["sudo apt install -y wl-clipboard"]
        );

        let cap = report
            .items
            .iter()
            .find(|i| i.id == "privileges.socket_pids")
            .expect("socket_pids");
        assert!(cap.auto_applicable);
        assert_eq!(
            cap.native_commands,
            vec!["sudo setcap cap_dac_read_search+ep /usr/local/bin/s2"]
        );
    }

    #[test]
    fn fedora_bluefin_firewalld_running_reports_action_needed_and_auto_applicable() {
        let probe = LinuxSetupProbe {
            distro: "Bluefin 41 (Fedora Silverblue)".to_owned(),
            os_release_id: "bluefin".to_owned(),
            os_release_id_like: "fedora".to_owned(),
            is_ostree: true,
            firewalld_running: true,
            firewalld_allow_7722: false,
            firewalld_allow_5353: false,
            ..base_probe()
        };

        let report = synthesize_linux_setup(&probe);
        assert!(!report.ready_for_fleet);
        assert_eq!(report.action_needed_count, 1);

        let fw = report
            .items
            .iter()
            .find(|i| i.id == "firewall.firewalld")
            .expect("firewall.firewalld");
        assert_eq!(fw.status, SetupItemStatus::action_needed);
        assert!(fw.requires_elevation);
        assert!(fw.auto_applicable);
        assert_eq!(
            fw.native_commands,
            vec![
                "sudo firewall-cmd --permanent --add-port=7722/tcp --add-port=5353/udp",
                "sudo firewall-cmd --reload",
            ]
        );

        let ffmpeg = report
            .items
            .iter()
            .find(|i| i.id == "media.ffmpeg")
            .expect("media.ffmpeg");
        assert_eq!(
            ffmpeg.native_commands,
            vec!["sudo rpm-ostree install ffmpeg"]
        );
    }

    #[test]
    fn alpine_openrc_with_doas_and_no_ffmpeg() {
        let probe = LinuxSetupProbe {
            host: "stone-alpine".to_owned(),
            distro: "Alpine Linux v3.21".to_owned(),
            os_release_id: "alpine".to_owned(),
            os_release_id_like: String::new(),
            init_system: "openrc".to_owned(),
            adapter_id: "linux/procfs+sysfs+openrc".to_owned(),
            caller: "admin".to_owned(),
            caller_elevated: false,
            elevation_tool: "doas".to_owned(),
            has_ffmpeg: false,
            graphical_session: false,
            ..base_probe()
        };

        let report = synthesize_linux_setup(&probe);
        assert!(report.ready_for_core);
        assert!(report.ready_for_fleet);

        // No active firewall -> open satisfied
        let fw = report
            .items
            .iter()
            .find(|i| i.id == "firewall.host")
            .expect("firewall.host");
        assert_eq!(fw.status, SetupItemStatus::satisfied);

        // Headless host must NOT emit desktop.clipboard
        assert!(
            !report.items.iter().any(|i| i.id == "desktop.clipboard"),
            "headless host should omit desktop.clipboard"
        );

        // Alpine ffmpeg command uses doas + apk add ffmpeg
        let ffmpeg = report
            .items
            .iter()
            .find(|i| i.id == "media.ffmpeg")
            .expect("media.ffmpeg");
        assert_eq!(ffmpeg.status, SetupItemStatus::optional);
        assert_eq!(ffmpeg.elevation_tool, "doas");
        assert_eq!(ffmpeg.native_commands, vec!["doas apk add ffmpeg"]);

        // OpenRC daemon snippet
        let daemon = report
            .items
            .iter()
            .find(|i| i.id == "daemon.service")
            .expect("daemon.service");
        assert_eq!(daemon.status, SetupItemStatus::optional);
        assert!(!daemon.auto_applicable);
        let snippet = daemon.config_snippet.as_deref().expect("openrc snippet");
        assert!(snippet.contains("#!/sbin/openrc-run"));
        assert!(snippet.contains("supervise-daemon"));
        assert!(daemon.native_commands.iter().any(|c| c.contains("doas rc-update add s2 default")));
    }

    #[test]
    fn elevated_root_and_cap_dac_read_search_are_satisfied() {
        let root_probe = LinuxSetupProbe {
            caller: "root".to_owned(),
            caller_elevated: true,
            elevation_tool: String::new(),
            has_cap_dac_read_search: true,
            has_ffmpeg: true,
            has_virtual_display_runtime: true,
            daemon_service_path: Some("/etc/systemd/system/s2.service".to_owned()),
            ..base_probe()
        };

        let report = synthesize_linux_setup(&root_probe);
        assert!(report.ready_for_core);
        assert!(report.ready_for_fleet);
        assert_eq!(report.action_needed_count, 0);
        assert_eq!(report.manual_declarative_count, 0);
        assert_eq!(report.optional_count, 0);
        assert!(report.items.iter().all(|i| i.status == SetupItemStatus::satisfied));

        // Unprivileged user with CAP_DAC_READ_SEARCH still satisfies socket_pids
        let cap_only_probe = LinuxSetupProbe {
            caller: "leo".to_owned(),
            caller_elevated: false,
            has_cap_dac_read_search: true,
            ..base_probe()
        };
        let cap_report = synthesize_linux_setup(&cap_only_probe);
        let socket_item = cap_report
            .items
            .iter()
            .find(|i| i.id == "privileges.socket_pids")
            .expect("socket_pids");
        assert_eq!(socket_item.status, SetupItemStatus::satisfied);
        let svc_item = cap_report
            .items
            .iter()
            .find(|i| i.id == "privileges.service_control")
            .expect("service_control");
        assert_eq!(svc_item.status, SetupItemStatus::optional);
    }

    #[test]
    fn parses_proc_status_cap_eff_and_firewall_configs() {
        let status = "Name:\ts2\nUid:\t1000\t1000\t1000\t1000\nCapEff:\t0000000000000004\n";
        let cap = parse_proc_status_cap_eff(status).expect("CapEff");
        assert_eq!(cap, 0x4);
        assert!(has_cap_dac_read_search_bit(cap));
        assert!(!has_cap_dac_read_search_bit(0x0));
        assert!(!has_cap_dac_read_search_bit(0x3));

        let nix_commented = "\
{
  # networking.firewall.allowedTCPPorts = [ 7722 ];
  # networking.firewall.allowedUDPPorts = [ 5353 ];
  networking.firewall.allowedTCPPorts = [ 22 ];
}";
        let parsed_commented = parse_nixos_config_ports(nix_commented);
        assert!(!parsed_commented.allow_7722);
        assert!(!parsed_commented.allow_5353);
        assert!(!parsed_commented.firewall_disabled);

        let nix_multiline = "\
{
  networking.firewall = {
    enable = true;
    allowedTCPPorts = [
      22
      7722
    ];
    allowedUDPPorts = [
      5353
    ];
  };
}";
        let parsed_ok = parse_nixos_config_ports(nix_multiline);
        assert!(parsed_ok.allow_7722);
        assert!(parsed_ok.allow_5353);
        assert!(!parsed_ok.firewall_disabled);

        assert!(parse_ufw_conf_enabled("# comment\nENABLED=yes\n"));
        assert!(!parse_ufw_conf_enabled("ENABLED=no\n"));

        let ufw_out = "\
Status: active

To                         Action      From
--                         ------      ----
22/tcp                     ALLOW       Anywhere
7722/tcp                   ALLOW       Anywhere
";
        assert_eq!(parse_ufw_status(ufw_out), (true, true, false));
        assert_eq!(
            parse_firewalld_ports("7722/tcp 5353/udp 8080/tcp\n"),
            (true, true)
        );
        assert_eq!(
            parse_nft_ruleset_ports("tcp dport { 22, 7722 } accept\nudp dport 5353 accept\n"),
            (true, true)
        );
    }

    #[test]
    fn covers_arch_fedora_systemd_daemon_and_x11_clipboard_variants() {
        let cachy = LinuxSetupProbe {
            distro: "CachyOS".to_owned(),
            os_release_id: "cachyos".to_owned(),
            os_release_id_like: "arch".to_owned(),
            graphical_session: true,
            x11: true,
            has_xclip: true,
            ..base_probe()
        };
        let cachy_report = synthesize_linux_setup(&cachy);
        let ffmpeg = cachy_report
            .items
            .iter()
            .find(|i| i.id == "media.ffmpeg")
            .expect("ffmpeg");
        assert_eq!(
            ffmpeg.native_commands,
            vec!["sudo pacman -S --noconfirm ffmpeg"]
        );
        let clip = cachy_report
            .items
            .iter()
            .find(|i| i.id == "desktop.clipboard")
            .expect("clipboard");
        assert_eq!(clip.status, SetupItemStatus::satisfied);
        let daemon = cachy_report
            .items
            .iter()
            .find(|i| i.id == "daemon.service")
            .expect("daemon");
        assert_eq!(daemon.status, SetupItemStatus::optional);
        let snippet = daemon.config_snippet.as_deref().expect("systemd snippet");
        assert!(snippet.contains("[Unit]"));
        assert!(snippet.contains("ExecStart=/usr/local/bin/s2 serve --bind 0.0.0.0:7722"));

        let fedora = LinuxSetupProbe {
            distro: "Fedora Linux 41 (Workstation Edition)".to_owned(),
            os_release_id: "fedora".to_owned(),
            os_release_id_like: String::new(),
            is_ostree: false,
            ..base_probe()
        };
        let fedora_report = synthesize_linux_setup(&fedora);
        let fedora_ffmpeg = fedora_report
            .items
            .iter()
            .find(|i| i.id == "media.ffmpeg")
            .expect("fedora ffmpeg");
        assert_eq!(
            fedora_ffmpeg.native_commands,
            vec!["sudo dnf install -y ffmpeg"]
        );
    }

    #[test]
    fn void_linux_runit_daemon_snippet_and_xbps_commands() {
        let probe = LinuxSetupProbe {
            host: "void-box".to_owned(),
            distro: "Void Linux".to_owned(),
            os_release_id: "void".to_owned(),
            os_release_id_like: String::new(),
            init_system: "runit".to_owned(),
            adapter_id: "linux/procfs+sysfs+runit".to_owned(),
            caller: "leo".to_owned(),
            caller_elevated: false,
            elevation_tool: "sudo".to_owned(),
            has_ffmpeg: false,
            exe_path: "/usr/local/bin/s2".to_owned(),
            daemon_service_path: None,
            ..base_probe()
        };

        let report = synthesize_linux_setup(&probe);
        assert!(report.ready_for_core);
        assert!(report.ready_for_fleet);
        assert_eq!(report.init_system, "runit");

        let ffmpeg = report
            .items
            .iter()
            .find(|i| i.id == "media.ffmpeg")
            .expect("media.ffmpeg");
        assert_eq!(
            ffmpeg.native_commands,
            vec!["sudo xbps-install -Sy ffmpeg"]
        );

        let daemon = report
            .items
            .iter()
            .find(|i| i.id == "daemon.service")
            .expect("daemon.service");
        assert_eq!(daemon.status, SetupItemStatus::optional);
        assert!(daemon.requires_elevation);
        assert_eq!(daemon.elevation_tool, "sudo");
        assert!(!daemon.auto_applicable);
        assert_eq!(
            daemon.native_commands,
            vec![
                "sudo chmod +x /etc/sv/s2/run",
                "sudo ln -s /etc/sv/s2 /var/service/s2",
            ]
        );
        let snippet = daemon.config_snippet.as_deref().expect("runit snippet");
        assert!(snippet.contains("#!/bin/sh\nexec 2>&1\nexec /usr/local/bin/s2 serve --bind 0.0.0.0:7722"));

        // When /var/service/s2 exists, daemon.service is satisfied
        let installed_probe = LinuxSetupProbe {
            daemon_service_path: Some("/var/service/s2".to_owned()),
            ..probe
        };
        let installed_report = synthesize_linux_setup(&installed_probe);
        let installed_daemon = installed_report
            .items
            .iter()
            .find(|i| i.id == "daemon.service")
            .expect("daemon.service satisfied");
        assert_eq!(installed_daemon.status, SetupItemStatus::satisfied);
        assert!(installed_daemon.detected_detail.contains("/var/service/s2"));
    }

    #[test]
    fn priv_tty_console_setup_probe_covers_satisfied_missing_group_alpine_and_nixos() {
        // Absent /dev/vcsa* omits priv-tty-console cleanly.
        let absent_report = synthesize_linux_setup(&base_probe());
        assert!(
            !absent_report
                .items
                .iter()
                .any(|i| i.id == "priv-tty-console")
        );

        // Satisfied when readable, elevated, or in tty group.
        for satisfied_probe in [
            LinuxSetupProbe {
                console_vcsa_present: true,
                console_vcsa_readable: true,
                ..base_probe()
            },
            LinuxSetupProbe {
                console_vcsa_present: true,
                caller_elevated: true,
                caller: "root".to_owned(),
                ..base_probe()
            },
            LinuxSetupProbe {
                console_vcsa_present: true,
                caller_in_tty_group: true,
                ..base_probe()
            },
        ] {
            let report = synthesize_linux_setup(&satisfied_probe);
            let item = report
                .items
                .iter()
                .find(|i| i.id == "priv-tty-console")
                .expect("priv-tty-console item");
            assert_eq!(item.category, SetupCategory::privileges);
            assert_eq!(item.status, SetupItemStatus::satisfied);
            assert!(!item.auto_applicable);
            assert!(item.native_commands.is_empty());
        }

        // Missing tty group on systemd/Ubuntu -> action_needed + `sudo usermod -aG tty operator`
        let ubuntu_missing = LinuxSetupProbe {
            console_vcsa_present: true,
            console_vcsa_readable: false,
            caller_in_tty_group: false,
            ..base_probe()
        };
        let ubuntu_report = synthesize_linux_setup(&ubuntu_missing);
        let ubuntu_item = ubuntu_report
            .items
            .iter()
            .find(|i| i.id == "priv-tty-console")
            .expect("ubuntu priv-tty-console");
        assert_eq!(ubuntu_item.category, SetupCategory::privileges);
        assert_eq!(ubuntu_item.status, SetupItemStatus::action_needed);
        assert!(!ubuntu_item.auto_applicable);
        assert_eq!(
            ubuntu_item.native_commands,
            vec!["sudo usermod -aG tty operator"]
        );
        assert!(ubuntu_item.config_snippet.is_none());

        // Missing tty group on Alpine with doas -> `doas addgroup admin tty`
        let alpine_missing = LinuxSetupProbe {
            distro: "Alpine Linux v3.21".to_owned(),
            os_release_id: "alpine".to_owned(),
            os_release_id_like: String::new(),
            init_system: "openrc".to_owned(),
            caller: "admin".to_owned(),
            elevation_tool: "doas".to_owned(),
            console_vcsa_present: true,
            console_vcsa_readable: false,
            ..base_probe()
        };
        let alpine_report = synthesize_linux_setup(&alpine_missing);
        let alpine_item = alpine_report
            .items
            .iter()
            .find(|i| i.id == "priv-tty-console")
            .expect("alpine priv-tty-console");
        assert_eq!(alpine_item.status, SetupItemStatus::action_needed);
        assert!(!alpine_item.auto_applicable);
        assert_eq!(alpine_item.native_commands, vec!["doas addgroup admin tty"]);

        // Missing tty group on NixOS -> manual_declarative + extraGroups snippet
        let nixos_missing = LinuxSetupProbe {
            distro: "NixOS 26.11 (Vicuna)".to_owned(),
            os_release_id: "nixos".to_owned(),
            os_release_id_like: String::new(),
            is_nixos: true,
            caller: "leo".to_owned(),
            elevation_tool: "sudo".to_owned(),
            console_vcsa_present: true,
            console_vcsa_readable: false,
            ..base_probe()
        };
        let nixos_report = synthesize_linux_setup(&nixos_missing);
        let nixos_item = nixos_report
            .items
            .iter()
            .find(|i| i.id == "priv-tty-console")
            .expect("nixos priv-tty-console");
        assert_eq!(nixos_item.category, SetupCategory::privileges);
        assert_eq!(nixos_item.status, SetupItemStatus::manual_declarative);
        assert!(!nixos_item.auto_applicable);
        assert_eq!(
            nixos_item.native_commands,
            vec!["sudo nixos-rebuild switch"]
        );
        let snippet = nixos_item
            .config_snippet
            .as_deref()
            .expect("nixos tty extraGroups snippet");
        assert!(snippet.contains("users.users.leo.extraGroups = [ \"tty\" ];"));

        // Pure `/proc/self/status` + `/etc/group` tty membership parser.
        let etc_group = "root:x:0:\ntty:x:5:\nwheel:x:10:leo\n";
        let status_in_tty = "Name:\ts2\nGid:\t1000\t1000\t1000\t1000\nGroups:\t5 10 1000 \n";
        let status_not_in_tty = "Name:\ts2\nGid:\t1000\t1000\t1000\t1000\nGroups:\t10 1000 \n";
        assert!(parse_tty_group_membership(status_in_tty, etc_group));
        assert!(!parse_tty_group_membership(status_not_in_tty, etc_group));
        assert!(!parse_tty_group_membership(status_in_tty, "root:x:0:\n"));
    }

    #[test]
    fn media_virtual_display_setup_item_only_emitted_when_headless_without_runtime() {
        // Headless Ubuntu with no virtual display runtime -> emits read-only optional item.
        let headless_ubuntu = LinuxSetupProbe {
            graphical_session: false,
            has_virtual_display_runtime: false,
            ..base_probe()
        };
        let report = synthesize_linux_setup(&headless_ubuntu);
        let item = report
            .items
            .iter()
            .find(|i| i.id == "media-virtual-display")
            .expect("media-virtual-display item");
        assert_eq!(item.category, SetupCategory::media_desktop);
        assert_eq!(item.status, SetupItemStatus::optional);
        assert!(!item.auto_applicable);
        assert_eq!(item.native_commands, vec!["sudo apt install -y weston"]);

        // Headless NixOS -> declarative configuration snippet, never auto-applied.
        let headless_nix = LinuxSetupProbe {
            distro: "NixOS 26.11".to_owned(),
            os_release_id: "nixos".to_owned(),
            is_nixos: true,
            graphical_session: false,
            has_virtual_display_runtime: false,
            ..base_probe()
        };
        let nix_report = synthesize_linux_setup(&headless_nix);
        let nix_item = nix_report
            .items
            .iter()
            .find(|i| i.id == "media-virtual-display")
            .expect("nixos media-virtual-display");
        assert!(!nix_item.auto_applicable);
        assert!(
            nix_item
                .config_snippet
                .as_deref()
                .unwrap_or("")
                .contains("pkgs.weston")
        );

        // Omitted when graphical session is active OR virtual display runtime is installed.
        let desktop_probe = LinuxSetupProbe {
            graphical_session: true,
            wayland: true,
            has_virtual_display_runtime: false,
            ..base_probe()
        };
        assert!(
            !synthesize_linux_setup(&desktop_probe)
                .items
                .iter()
                .any(|i| i.id == "media-virtual-display")
        );

        let installed_probe = LinuxSetupProbe {
            graphical_session: false,
            has_virtual_display_runtime: true,
            virtual_display_runtimes: vec!["weston".to_owned()],
            ..base_probe()
        };
        assert!(
            !synthesize_linux_setup(&installed_probe)
                .items
                .iter()
                .any(|i| i.id == "media-virtual-display")
        );
    }
}
