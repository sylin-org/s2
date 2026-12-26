use crate::identity::InitSystem;
use s2_engine::{AudioCaptureInfo, FFT_SIZE, RawAudioChunk, S2Error};
use s2_spec::{
    AudioChannelLayout, AudioDeviceRecord, AudioDirection, ClipboardMimeEntry, NamespaceAccess,
    NamespaceDescriptor, NamespaceKind, NamespacePath, NamespaceReadReport, NamespaceReceipt,
    NamespaceSensitivity, NamespaceValue, display_namespace_descriptors, normalize_color_token,
    system_events_descriptor, system_name_descriptor, validate_hostname,
    wave1_namespace_descriptors,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);
pub(crate) const CMD_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_CACHE_TTL: Duration = Duration::from_secs(2);
const MAX_CLIPBOARD_BYTES: usize = 32 * 1024 * 1024;

// ============================================================================
// CAPABILITY PROBE & HONEST CAPABILITY LATTICE
// ============================================================================

/// Detected Linux audio server backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioBackend {
    None,
    /// PipeWire (`pipewire-pulse`) or PulseAudio via `pactl`.
    PulsePactl,
    /// Native PipeWire via WirePlumber `wpctl`.
    WirePlumber,
}

impl AudioBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::PulsePactl => "linux/pulse-pipewire",
            Self::WirePlumber => "linux/wireplumber",
        }
    }
}

/// Detected Linux appearance backend (graded capability lattice).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppearanceBackend {
    /// Headless / TTY Linux (no `DISPLAY` and no `WAYLAND_DISPLAY`): ANSI color palette only.
    TtyAnsi,
    /// Pop!_OS COSMIC desktop backed by native `cosmic-config` v1 RON files.
    CosmicConfig,
    /// GNOME / GTK desktop backed by `gsettings`.
    GnomeGsettings,
    /// KDE Plasma desktop backed by `kreadconfig6`/`kreadconfig5` + `plasma-apply-wallpaperimage`.
    KdePlasma,
    /// Hyprland Wayland compositor backed by `hyprctl` (+ optional `swww`).
    Hyprland,
    /// Graphical session without a recognized DE CLI tool.
    GenericDesktop,
}

impl AppearanceBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::TtyAnsi => "linux/tty-ansi",
            Self::CosmicConfig => "linux/cosmic-config",
            Self::GnomeGsettings => "linux/gnome-gsettings",
            Self::KdePlasma => "linux/kde-plasma",
            Self::Hyprland => "linux/hyprland",
            Self::GenericDesktop => "linux/xdg-desktop",
        }
    }

    pub fn is_desktop(self) -> bool {
        !matches!(self, Self::TtyAnsi)
    }
}

/// Detected Linux clock / NTP backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockBackend {
    SystemdTimedatectl,
    Chronyc,
    PosixClock,
}

impl ClockBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::SystemdTimedatectl => "linux/timedatectl",
            Self::Chronyc => "linux/chronyc",
            Self::PosixClock => "linux/posix-clock",
        }
    }
}

/// Detected Linux clipboard backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardBackend {
    None,
    WaylandWlClip,
    X11Xclip,
    X11Xsel,
}

impl ClipboardBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::WaylandWlClip => "linux/wl-clipboard",
            Self::X11Xclip => "linux/xclip",
            Self::X11Xsel => "linux/xsel",
        }
    }
}

/// Snapshot of genuinely available Wave-1 namespace backends on the Linux host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinuxNamespaceProbe {
    pub graphical: bool,
    pub wayland: bool,
    pub x11: bool,
    pub audio: AudioBackend,
    pub appearance: AppearanceBackend,
    pub clock: ClockBackend,
    pub clipboard: ClipboardBackend,
}

/// Signals used to deterministically compute [`LinuxNamespaceProbe`] (enables pure unit tests).
#[derive(Clone, Debug, Default)]
pub struct ProbeSignals {
    pub wayland_display: Option<String>,
    pub x11_display: Option<String>,
    pub xdg_current_desktop: Option<String>,
    pub hyprland_signature: Option<String>,
    pub has_pactl_devices: bool,
    pub has_wpctl_devices: bool,
    pub has_gsettings: bool,
    pub has_kde_config: bool,
    pub has_hyprctl: bool,
    pub has_timedatectl: bool,
    pub has_chronyc: bool,
    pub has_wl_clipboard: bool,
    pub has_xclip: bool,
    pub has_xsel: bool,
}

impl LinuxNamespaceProbe {
    /// Synthesizes a [`LinuxNamespaceProbe`] from passive environment and probe signals.
    pub fn from_signals(sig: &ProbeSignals) -> Self {
        let wayland = sig
            .wayland_display
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let x11 = sig
            .x11_display
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let graphical = wayland || x11;

        let audio = if sig.has_pactl_devices {
            AudioBackend::PulsePactl
        } else if sig.has_wpctl_devices {
            AudioBackend::WirePlumber
        } else {
            AudioBackend::None
        };

        let desktop_low = sig
            .xdg_current_desktop
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        let has_hypr_sig = sig
            .hyprland_signature
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());

        let appearance = if !graphical {
            AppearanceBackend::TtyAnsi
        } else if desktop_low.contains("cosmic") {
            AppearanceBackend::CosmicConfig
        } else if (has_hypr_sig || desktop_low.contains("hyprland")) && sig.has_hyprctl {
            AppearanceBackend::Hyprland
        } else if (desktop_low.contains("kde") || desktop_low.contains("plasma"))
            && sig.has_kde_config
        {
            AppearanceBackend::KdePlasma
        } else if sig.has_gsettings {
            AppearanceBackend::GnomeGsettings
        } else if sig.has_kde_config {
            AppearanceBackend::KdePlasma
        } else if sig.has_hyprctl {
            AppearanceBackend::Hyprland
        } else {
            AppearanceBackend::GenericDesktop
        };

        let clock = if sig.has_timedatectl {
            ClockBackend::SystemdTimedatectl
        } else if sig.has_chronyc {
            ClockBackend::Chronyc
        } else {
            ClockBackend::PosixClock
        };

        let clipboard = if wayland && sig.has_wl_clipboard {
            ClipboardBackend::WaylandWlClip
        } else if x11 && sig.has_xclip {
            ClipboardBackend::X11Xclip
        } else if x11 && sig.has_xsel {
            ClipboardBackend::X11Xsel
        } else {
            ClipboardBackend::None
        };

        Self {
            graphical,
            wayland,
            x11,
            audio,
            appearance,
            clock,
            clipboard,
        }
    }

    /// Convenience preset representing a headless Linux server / Stone (no GUI, no audio).
    pub fn headless_stone() -> Self {
        Self::from_signals(&ProbeSignals {
            has_timedatectl: true,
            ..ProbeSignals::default()
        })
    }
}

/// Cached or pinned namespace probe stored on `LinuxAdapter`.
#[derive(Clone, Debug)]
pub struct CachedProbe {
    pub probe: LinuxNamespaceProbe,
    pub pinned: bool,
    pub captured_at: Instant,
}

/// Stateful TTY/fallback appearance colors (used on headless TTY hosts and generic desktops).
#[derive(Clone, Debug)]
pub struct TtyAppearanceState {
    pub background_color: String,
    pub foreground_color: String,
    pub theme: String,
    pub background_image: String,
    pub background_fit: String,
}

impl Default for TtyAppearanceState {
    fn default() -> Self {
        let (fg, bg) = parse_colorfgbg_env(std::env::var("COLORFGBG").ok().as_deref());
        Self {
            background_color: bg,
            foreground_color: fg,
            theme: "dark".to_owned(),
            background_image: String::new(),
            background_fit: "cover".to_owned(),
        }
    }
}

/// Resolves the live or pinned probe, refreshing live probes after [`PROBE_CACHE_TTL`].
pub fn resolve_probe(cache: &Mutex<Option<CachedProbe>>) -> LinuxNamespaceProbe {
    if let Ok(guard) = cache.lock()
        && let Some(ref entry) = *guard
        && (entry.pinned || entry.captured_at.elapsed() < PROBE_CACHE_TTL)
    {
        return entry.probe.clone();
    }

    let fresh = probe_host_namespaces();
    if let Ok(mut guard) = cache.lock() {
        // Re-check in case pinned concurrently.
        if let Some(ref entry) = *guard
            && entry.pinned
        {
            return entry.probe.clone();
        }
        *guard = Some(CachedProbe {
            probe: fresh.clone(),
            pinned: false,
            captured_at: Instant::now(),
        });
    }
    fresh
}

/// Infers the active desktop environment from running process `comm` names when
/// `XDG_CURRENT_DESKTOP` is absent (e.g., over bare SSH or inside a background `s2 serve` daemon).
pub fn infer_desktop_from_process_names<'a>(
    comms: impl IntoIterator<Item = &'a str>,
) -> Option<&'static str> {
    let mut found_cosmic = false;
    let mut found_kde = false;
    let mut found_gnome = false;
    let mut found_hypr = false;
    let mut found_sway = false;

    for raw in comms {
        let name = raw.trim();
        match name {
            "cosmic-comp" | "cosmic-session" => found_cosmic = true,
            "plasmashell" | "kwin_wayland" | "kwin_wayland_wr" | "kwin_x11" | "startplasma-way" => {
                found_kde = true;
            }
            "gnome-shell" => found_gnome = true,
            "Hyprland" => found_hypr = true,
            "sway" => found_sway = true,
            _ => {}
        }
    }

    if found_cosmic {
        Some("COSMIC")
    } else if found_hypr {
        Some("Hyprland")
    } else if found_kde {
        Some("KDE")
    } else if found_gnome {
        Some("GNOME")
    } else if found_sway {
        Some("sway")
    } else {
        None
    }
}

fn detect_running_desktop_from_proc() -> Option<String> {
    let entries = fs::read_dir("/proc").ok()?;
    let mut comms = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(comm) = fs::read_to_string(entry.path().join("comm")) {
            let trimmed = comm.trim();
            if !trimmed.is_empty() {
                comms.push(trimmed.to_owned());
            }
        }
    }
    infer_desktop_from_process_names(comms.iter().map(String::as_str)).map(str::to_owned)
}

/// Fast, bounded live host probe for Wave-1 Linux namespaces.
pub fn probe_host_namespaces() -> LinuxNamespaceProbe {
    let (wayland_display, x11_display, _) = crate::desktop::detect_display_env();
    let xdg_current_desktop =
        non_empty_env("XDG_CURRENT_DESKTOP").or_else(detect_running_desktop_from_proc);
    let hyprland_signature = non_empty_env("HYPRLAND_INSTANCE_SIGNATURE");

    let has_pactl_devices = if command_in_path("pactl") {
        read_audio_devices_pactl()
            .map(|devs| !devs.is_empty())
            .unwrap_or(false)
    } else {
        false
    };

    let has_wpctl_devices = if !has_pactl_devices && command_in_path("wpctl") {
        read_audio_devices_wpctl()
            .map(|devs| !devs.is_empty())
            .unwrap_or(false)
    } else {
        false
    };

    let has_gsettings = command_in_path("gsettings");
    let has_kde_config = command_in_path("kreadconfig6") || command_in_path("kreadconfig5");
    let has_hyprctl = command_in_path("hyprctl");
    let has_timedatectl = command_in_path("timedatectl");
    let has_chronyc = command_in_path("chronyc");
    let has_wl_clipboard = command_in_path("wl-paste") && command_in_path("wl-copy");
    let has_xclip = command_in_path("xclip");
    let has_xsel = command_in_path("xsel");

    LinuxNamespaceProbe::from_signals(&ProbeSignals {
        wayland_display,
        x11_display,
        xdg_current_desktop,
        hyprland_signature,
        has_pactl_devices,
        has_wpctl_devices,
        has_gsettings,
        has_kde_config,
        has_hyprctl,
        has_timedatectl,
        has_chronyc,
        has_wl_clipboard,
        has_xclip,
        has_xsel,
    })
}

/// Builds the honest capability catalog matching only what is genuinely available on this host.
pub fn build_capabilities(probe: &LinuxNamespaceProbe) -> Vec<NamespaceDescriptor> {
    let all = wave1_namespace_descriptors(
        probe.audio.label(),
        probe.appearance.label(),
        probe.clock.label(),
        probe.clipboard.label(),
    );

    let mut out = Vec::with_capacity(all.len());
    for mut desc in all {
        if desc.namespace.starts_with("system.audio") {
            if probe.audio == AudioBackend::None {
                continue;
            }
            out.push(desc);
        } else if desc.namespace.starts_with("system.appearance") {
            if probe.appearance == AppearanceBackend::TtyAnsi {
                match desc.namespace.as_str() {
                    "system.appearance" => {
                        desc.summary =
                            "TTY ANSI console background and foreground color palette.".into();
                        out.push(desc);
                    }
                    "system.appearance.background.color" => {
                        desc.summary =
                            "TTY ANSI console background color (OSC 11, normalized to `#rrggbb`)."
                                .into();
                        out.push(desc);
                    }
                    "system.appearance.foreground.color" => {
                        desc.summary =
                            "TTY ANSI console foreground color (OSC 10, normalized to `#rrggbb`)."
                                .into();
                        out.push(desc);
                    }
                    // Headless / TTY Linux MUST NOT advertise theme or background.image.
                    _ => continue,
                }
            } else {
                out.push(desc);
            }
        } else if desc.namespace.starts_with("system.clock") {
            // ALWAYS advertised on every Linux host.
            out.push(desc);
        } else if desc.namespace.starts_with("system.clipboard") {
            if probe.clipboard == ClipboardBackend::None {
                continue;
            }
            out.push(desc);
        }
    }
    if let Some(display_backend) = crate::desktop::display_backend_for_probe(probe) {
        out.extend(display_namespace_descriptors(display_backend));
    }
    let events_backend = if probe.audio == AudioBackend::PulsePactl {
        "linux/pactl+diff"
    } else {
        "linux/diff"
    };
    out.push(system_events_descriptor(events_backend));
    out
}

pub(crate) fn capability_unavailable(
    probe: &LinuxNamespaceProbe,
    host: &str,
    namespace: &str,
    reason: impl Into<String>,
) -> S2Error {
    let caps = build_capabilities(probe);
    let parent_prefix = NamespacePath::parse(namespace)
        .map(|p| p.parent_prefix())
        .unwrap_or_else(|_| match namespace.rsplit_once('.') {
            Some((p, _)) => p.to_owned(),
            None => namespace.to_owned(),
        });
    let prefix_dot = format!("{parent_prefix}.");

    let mut found: BTreeSet<String> = caps
        .iter()
        .filter(|d| {
            !d.namespace.eq_ignore_ascii_case(namespace)
                && (d.namespace.eq_ignore_ascii_case(&parent_prefix)
                    || d.namespace
                        .to_ascii_lowercase()
                        .starts_with(&prefix_dot.to_ascii_lowercase()))
        })
        .map(|d| d.namespace.clone())
        .collect();

    if found.is_empty() {
        for d in &caps {
            if let Ok(parsed) = NamespacePath::parse(&d.namespace)
                && let Some(root) = parsed.top_level_namespace()
            {
                found.insert(root);
            }
        }
    }

    S2Error::CapabilityUnavailable {
        namespace: namespace.to_owned(),
        host: host.to_owned(),
        reason: reason.into(),
        siblings: found.into_iter().collect(),
    }
}

// ============================================================================
// SYSTEM.NAME (HOSTNAME) — INIT-AWARE + NIXOS DECLARATIVE GUARD
// ============================================================================

/// Detects whether this Linux host is NixOS (`/etc/NIXOS` or `os-release` mentions NixOS).
pub fn detect_is_nixos() -> bool {
    if std::path::Path::new("/etc/NIXOS").exists() {
        return true;
    }
    let os_release = fs::read_to_string("/etc/os-release")
        .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    let info = crate::host::parse_os_release(&os_release);
    info.pretty_name.to_ascii_lowercase().contains("nixos")
        || os_release.to_ascii_lowercase().contains("id=nixos")
}

/// Returns the canonical backend label for `system.name` based on init system and NixOS flag.
pub fn hostname_backend_for(init: InitSystem, is_nixos: bool) -> &'static str {
    if is_nixos {
        "linux/nixos-declarative"
    } else {
        match init {
            InitSystem::Systemd => "linux/hostnamectl",
            InitSystem::OpenRc => "linux/openrc-hostname",
            InitSystem::Runit => "linux/runit-hostname",
            InitSystem::Unknown => "linux/hostname",
        }
    }
}

/// Pure planner for Linux `set system.name <hostname>` across NixOS, systemd, OpenRC, runit, and fallback.
///
/// Returns `(backend, native_action, is_declarative)`.
pub fn plan_linux_set_hostname(
    init: InitSystem,
    is_nixos: bool,
    _current: &str,
    target: &str,
) -> (String, String, bool) {
    let backend = hostname_backend_for(init, is_nixos).to_owned();
    if is_nixos {
        let native_action = format!(
            "Set `networking.hostName = \"{target}\";` in /etc/nixos/configuration.nix and run `sudo nixos-rebuild switch`"
        );
        return (backend, native_action, true);
    }
    let native_action = match init {
        InitSystem::Systemd => format!("hostnamectl set-hostname {target}"),
        InitSystem::OpenRc => {
            format!("printf '%s\\n' {target} > /etc/hostname && hostname -F /etc/hostname")
        }
        InitSystem::Runit | InitSystem::Unknown => {
            format!("printf '%s\\n' {target} > /etc/hostname && hostname {target}")
        }
    };
    (backend, native_action, false)
}

fn get_system_name(init: InitSystem) -> NamespaceReadReport {
    let value = crate::host::read_hostname();
    let backend = hostname_backend_for(init, detect_is_nixos()).to_owned();
    NamespaceReadReport {
        namespace: "system.name".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Privileged,
        backend,
        value: NamespaceValue::String { value },
    }
}

fn set_system_name_with_context(
    init: InitSystem,
    is_nixos: bool,
    host: &str,
    current: &str,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if args.is_empty() {
        return Err(S2Error::Parse {
            message: "missing hostname value for `system.name`".into(),
            hint: "Example: `s2 set system.name node-01 --dry-run`".into(),
        });
    }
    if args.len() > 1 {
        return Err(S2Error::Query {
            domain: "system.name".into(),
            message: format!(
                "invalid hostname `{}`: expected a single RFC-1123 label without whitespace",
                args.join(" ")
            ),
            hint: "Use a single RFC-1123 label (1..=63 ASCII letters, digits, and `-`, e.g. `node-01`).".into(),
        });
    }
    let target = validate_hostname(&args[0]).map_err(|msg| S2Error::Query {
        domain: "system.name".into(),
        message: msg,
        hint: "Use a single RFC-1123 label (1..=63 ASCII letters, digits, and `-`, e.g. `node-01`).".into(),
    })?;

    let (backend, native_action, is_declarative) =
        plan_linux_set_hostname(init, is_nixos, current, &target);

    if dry_run {
        let message = if is_declarative {
            format!(
                "Dry-run plan (NixOS declarative): set `networking.hostName = \"{target}\";` in /etc/nixos/configuration.nix and run `sudo nixos-rebuild switch` (restart S² daemon / Koi to re-register mDNS & mesh identity)"
            )
        } else if current == target {
            format!(
                "Dry-run plan: host is already named `{target}`; no change required (mDNS/Koi identity unchanged)"
            )
        } else {
            format!(
                "Dry-run plan: would rename host `{current}` -> `{target}` via `{native_action}` (requires elevation; restart S² daemon / Koi to re-register mDNS & mesh identity)"
            )
        };
        return Ok(NamespaceReceipt {
            namespace: "system.name".into(),
            verb: "set".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required: true,
            elapsed_ms: 0,
            previous: Some(json!(current)),
            current: Some(json!(target)),
            message,
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.name".into()),
        });
    }

    if is_declarative {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.name".into(),
            host: host.to_owned(),
            reason: format!(
                "NixOS manages hostnames declaratively and will not be mutated imperatively; set `networking.hostName = \"{target}\";` in /etc/nixos/configuration.nix and run `sudo nixos-rebuild switch`"
            ),
            siblings: Vec::new(),
        });
    }

    if current == target {
        return Ok(NamespaceReceipt {
            namespace: "system.name".into(),
            verb: "set".into(),
            dry_run: false,
            outcome: "no_op".into(),
            backend,
            elevation_required: true,
            elapsed_ms: 0,
            previous: Some(json!(current)),
            current: Some(json!(target)),
            message: format!("Host is already named `{target}`; no change required."),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.name".into()),
        });
    }

    let started = Instant::now();
    match init {
        InitSystem::Systemd => {
            let out = run_cmd_capture("hostnamectl", &["set-hostname", &target], CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?;
            if !out.success {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                let low = stderr.to_ascii_lowercase();
                if low.contains("permission")
                    || low.contains("access denied")
                    || low.contains("not authorized")
                    || low.contains("authentication")
                    || low.contains("polkit")
                    || low.contains("operation not permitted")
                {
                    return Err(S2Error::Adapter(format!(
                        "permission denied executing `hostnamectl set-hostname {target}` (root/sudo elevation required): {stderr}"
                    )));
                }
                return Err(S2Error::Adapter(format!(
                    "`hostnamectl set-hostname {target}` failed (ensure root/sudo elevation): {stderr}"
                )));
            }
        }
        InitSystem::OpenRc => {
            fs::write("/etc/hostname", format!("{target}\n")).map_err(|e| {
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    S2Error::Adapter(
                        "permission denied writing `/etc/hostname` (root/sudo/doas elevation required to rename host)"
                            .into(),
                    )
                } else {
                    S2Error::Adapter(format!("failed to write `/etc/hostname`: {e}"))
                }
            })?;
            let out = run_cmd_capture("hostname", &["-F", "/etc/hostname"], CMD_TIMEOUT)
                .or_else(|_| run_cmd_capture("hostname", &[&target], CMD_TIMEOUT))
                .map_err(S2Error::Adapter)?;
            if !out.success {
                let fallback = run_cmd_capture("hostname", &[&target], CMD_TIMEOUT)
                    .map_err(S2Error::Adapter)?;
                if !fallback.success {
                    let stderr = String::from_utf8_lossy(&fallback.stderr).trim().to_owned();
                    return Err(S2Error::Adapter(format!(
                        "failed to apply live hostname `{target}` (root/sudo/doas elevation required): {stderr}"
                    )));
                }
            }
        }
        InitSystem::Runit | InitSystem::Unknown => {
            fs::write("/etc/hostname", format!("{target}\n")).map_err(|e| {
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    S2Error::Adapter(
                        "permission denied writing `/etc/hostname` (root/sudo/doas elevation required to rename host)"
                            .into(),
                    )
                } else {
                    S2Error::Adapter(format!("failed to write `/etc/hostname`: {e}"))
                }
            })?;
            let out = run_cmd_capture("hostname", &[&target], CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?;
            if !out.success {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                return Err(S2Error::Adapter(format!(
                    "failed to apply live hostname `{target}` (root/sudo/doas elevation required): {stderr}"
                )));
            }
        }
    }

    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    Ok(NamespaceReceipt {
        namespace: "system.name".into(),
        verb: "set".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend,
        elevation_required: true,
        elapsed_ms,
        previous: Some(json!(current)),
        current: Some(json!(target)),
        message: format!(
            "Renamed host `{current}` -> `{target}` (restart S² daemon / Koi to re-register mDNS & mesh identity)"
        ),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.name".into()),
    })
}

fn set_system_name(
    init: InitSystem,
    host: &str,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let current = crate::host::read_hostname();
    let is_nixos = detect_is_nixos();
    set_system_name_with_context(init, is_nixos, host, &current, args, dry_run)
}

// ============================================================================
// PUBLIC ADAPTER ENTRYPOINTS
// ============================================================================

pub fn namespace_capabilities(
    cache: &Mutex<Option<CachedProbe>>,
    init: InitSystem,
) -> Vec<NamespaceDescriptor> {
    let probe = resolve_probe(cache);
    let mut caps = build_capabilities(&probe);
    caps.push(system_name_descriptor(hostname_backend_for(
        init,
        detect_is_nixos(),
    )));
    let console_probe = crate::console::probe_console_availability(
        std::path::Path::new("/dev"),
        std::path::Path::new("/sys"),
    );
    if console_probe.present {
        caps.extend(s2_spec::console_descriptors(
            crate::console::CONSOLE_BACKEND,
            console_probe.readable,
            Some(crate::console::CONSOLE_SETUP_ITEM_ID),
            console_probe.reason.as_deref(),
        ));
    }
    let vd_probe = crate::desktop::probe_live_virtual_display_runtimes();
    caps.push(s2_spec::virtual_display_descriptor(
        &vd_probe.backend,
        true,
        vd_probe.available,
        Some(crate::desktop::VIRTUAL_DISPLAY_SETUP_ITEM_ID),
        vd_probe.reason.as_deref(),
    ));
    caps.extend(s2_spec::power_namespace_descriptors(
        crate::operator::power_backend_for(init),
        crate::operator::host_supports_suspend(),
    ));
    caps.extend(s2_spec::session_namespace_descriptors(
        crate::operator::session_backend_for(init),
        probe.graphical && init == InitSystem::Systemd,
    ));
    let (_, restart_supported) = crate::operator::detect_substrate_supervisor(init);
    caps.extend(s2_spec::substrate_namespace_descriptors(
        crate::operator::substrate_backend_for(init),
        restart_supported,
    ));
    let pkg_sig = crate::packages::probe_package_signals();
    let pkg_managers = crate::packages::detect_package_managers_from_signals(&pkg_sig);
    let pkg_backend = crate::packages::packages_backend_for(&pkg_managers);
    let (supports_upgrade, supports_install_remove) =
        crate::packages::primary_mutation_support(&pkg_managers);
    caps.extend(s2_spec::packages_namespace_descriptors(
        &pkg_backend,
        supports_upgrade,
        supports_install_remove,
    ));
    let update_backend = crate::packages::update_backend_for(&pkg_managers, pkg_sig.has_fwupdmgr);
    let supports_run = crate::packages::supports_update_run(&pkg_managers);
    caps.extend(s2_spec::update_namespace_descriptors(
        &update_backend,
        supports_run,
    ));
    caps
}

pub fn namespace_audio_devices(
    cache: &Mutex<Option<CachedProbe>>,
    host: &str,
) -> Result<Vec<AudioDeviceRecord>, S2Error> {
    let probe = resolve_probe(cache);
    match probe.audio {
        AudioBackend::None => Err(capability_unavailable(
            &probe,
            host,
            "system.audio.devices",
            "no reachable PipeWire or PulseAudio server with active endpoints on this host",
        )),
        AudioBackend::PulsePactl => read_audio_devices_pactl().map_err(S2Error::Adapter),
        AudioBackend::WirePlumber => read_audio_devices_wpctl().map_err(S2Error::Adapter),
    }
}

pub fn namespace_clipboard_mimes(
    cache: &Mutex<Option<CachedProbe>>,
    host: &str,
) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
    let probe = resolve_probe(cache);
    read_clipboard_mimes_with_probe(&probe, host)
}

pub fn namespace_get(
    cache: &Mutex<Option<CachedProbe>>,
    tty_state: &Mutex<TtyAppearanceState>,
    init: InitSystem,
    host: &str,
    path: &NamespacePath,
    mime_hint: Option<&str>,
) -> Result<NamespaceReadReport, S2Error> {
    if path.canonical == "system.name" {
        return Ok(get_system_name(init));
    }

    let probe = resolve_probe(cache);

    // Keyed audio device items: `system.audio.devices[.playback|.recording]/<id>[.<member>]`
    if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key)
        && matches!(
            col.as_str(),
            "system.audio.devices"
                | "system.audio.devices.playback"
                | "system.audio.devices.recording"
        )
    {
        return get_audio_device_item(&probe, host, path, col, item_key);
    }

    if path.canonical == "system.audio" || path.canonical.starts_with("system.audio.") {
        return get_audio_namespace(&probe, host, path);
    }
    if path.canonical == "system.appearance" || path.canonical.starts_with("system.appearance.") {
        return get_appearance_namespace(&probe, tty_state, host, path);
    }
    if path.canonical == "system.clock" || path.canonical.starts_with("system.clock.") {
        return get_clock_namespace(&probe, host, path);
    }
    if path.canonical == "system.clipboard" || path.canonical.starts_with("system.clipboard.") {
        return get_clipboard_namespace(&probe, host, path, mime_hint);
    }
    if path.canonical == "system.display.virtual" {
        let vd_probe = crate::desktop::probe_live_virtual_display_runtimes();
        return Ok(get_virtual_display_namespace_from(
            &vd_probe,
            std::path::Path::new("/sys"),
        ));
    }
    if path.canonical == "system.console"
        || path.canonical.starts_with("system.console.")
        || matches!(
            path.collection.as_deref(),
            Some("system.console") | Some("system.console.vts")
        )
    {
        return get_console_namespace_from(
            &probe,
            host,
            path,
            mime_hint,
            std::path::Path::new("/dev"),
            std::path::Path::new("/sys"),
        );
    }

    Err(capability_unavailable(
        &probe,
        host,
        &path.canonical,
        format!("capability `{}` is not available on this Linux host", path.canonical),
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn namespace_set(
    cache: &Mutex<Option<CachedProbe>>,
    tty_state: &Mutex<TtyAppearanceState>,
    init: InitSystem,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    blob: Option<(&str, &[u8])>,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if path.canonical == "system.name" {
        return set_system_name(init, host, args, dry_run);
    }

    let probe = resolve_probe(cache);

    if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key)
        && matches!(
            col.as_str(),
            "system.audio.devices"
                | "system.audio.devices.playback"
                | "system.audio.devices.recording"
        )
    {
        return set_audio_device_item(&probe, host, path, col, item_key, args, dry_run);
    }

    if path.canonical == "system.audio" || path.canonical.starts_with("system.audio.") {
        return set_audio_namespace(&probe, host, path, args, dry_run);
    }
    if path.canonical == "system.appearance" || path.canonical.starts_with("system.appearance.") {
        return set_appearance_namespace(&probe, tty_state, host, path, args, dry_run);
    }
    if path.canonical == "system.clock" || path.canonical.starts_with("system.clock.") {
        return set_clock_namespace(&probe, host, path, args, dry_run);
    }
    if path.canonical == "system.clipboard" || path.canonical.starts_with("system.clipboard.") {
        return set_clipboard_namespace(&probe, host, path, args, blob, dry_run);
    }
    if path.canonical == "system.display.virtual" {
        return Err(S2Error::Query {
            domain: path.canonical.clone(),
            message: "capability `system.display.virtual` is read-only (`access=ro`)".into(),
            hint: "Read it with `s2 get display.virtual`.".into(),
        });
    }

    Err(capability_unavailable(
        &probe,
        host,
        &path.canonical,
        format!("capability `{}` is not writable on this Linux host", path.canonical),
    ))
}

pub fn namespace_run(
    cache: &Mutex<Option<CachedProbe>>,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let probe = resolve_probe(cache);
    match path.canonical.as_str() {
        "system.clock.sync" => run_clock_sync(&probe, args, dry_run),
        "system.clipboard.clear" => run_clipboard_clear(&probe, host, dry_run),
        other => {
            if build_capabilities(&probe)
                .iter()
                .any(|d| d.namespace.eq_ignore_ascii_case(other))
            {
                Err(S2Error::Query {
                    domain: other.to_owned(),
                    message: format!(
                        "capability `{other}` is not an executable action (`access=exec`)"
                    ),
                    hint: format!("Inspect it with `s2 describe {other}`."),
                })
            } else {
                Err(capability_unavailable(
                    &probe,
                    host,
                    other,
                    format!("action `{other}` is not available on this Linux host"),
                ))
            }
        }
    }
}

// ============================================================================
// BOUNDED SUBPROCESS & PATH HELPERS (ZERO HANGING)
// ============================================================================

pub(crate) struct CmdOutput {
    pub(crate) success: bool,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

pub(crate) fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

pub(crate) fn command_in_path(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return true;
        }
    }
    false
}

pub(crate) fn run_cmd_capture(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<CmdOutput, String> {
    run_cmd_capture_bounded(program, args, timeout, MAX_CLIPBOARD_BYTES)
}

pub(crate) fn run_cmd_capture_bounded(
    program: &str,
    args: &[&str],
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<CmdOutput, String> {
    let owned_env = crate::desktop::display_child_env();
    let env_refs: Vec<(&str, &str)> = owned_env
        .iter()
        .map(|(k, v)| (*k, v.as_str()))
        .collect();
    run_cmd_capture_bounded_with_env(program, args, &env_refs, timeout, max_stdout_bytes)
}

pub(crate) fn run_cmd_capture_bounded_with_env(
    program: &str,
    args: &[&str],
    extra_env: &[(&str, &str)],
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<CmdOutput, String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    for (key, val) in extra_env {
        cmd.env(key, val);
    }
    run_prepared_capture_bounded(cmd, program, timeout, max_stdout_bytes)
}

pub(crate) fn run_prepared_capture_bounded(
    mut cmd: Command,
    program: &str,
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<CmdOutput, String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    // A short-lived capture helper may finish within a single polling tick.
    // Wake on stdout EOF, but still enforce the deadline if it closes early.
    let (done, wake) = std::sync::mpsc::channel();
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.take(max_stdout_bytes as u64).read_to_end(&mut buf);
        }
        let _ = done.send(());
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.take(64 * 1024).read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(format!("`{program}` timed out after {}ms", timeout.as_millis()));
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                match wake.recv_timeout(remaining.min(Duration::from_millis(8))) {
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        thread::sleep(remaining.min(Duration::from_micros(250)));
                    }
                    Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(format!("failed waiting for `{program}`: {e}"));
            }
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();

    Ok(CmdOutput {
        success: status.success(),
        stdout,
        stderr,
    })
}

/// Runs a command that reads `input` from stdin and may fork a background daemon (e.g. `wl-copy`,
/// `xclip -i`, `xsel -i`). Redirects stdout/stderr to null so forked daemons never hold pipes open.
fn run_cmd_with_stdin_detached_io(
    program: &str,
    args: &[&str],
    input: &[u8],
    timeout: Duration,
) -> Result<bool, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (key, val) in crate::desktop::display_child_env() {
        cmd.env(key, val);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;

    let payload = input.to_vec();
    let stdin_pipe = child.stdin.take();
    let writer = thread::spawn(move || {
        if let Some(mut pipe) = stdin_pipe {
            let _ = pipe.write_all(&payload);
            let _ = pipe.flush();
        }
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = writer.join();
                    return Err(format!("`{program}` timed out after {}ms", timeout.as_millis()));
                }
                thread::sleep(Duration::from_millis(8));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer.join();
                return Err(format!("failed waiting for `{program}`: {e}"));
            }
        }
    };

    let _ = writer.join();
    Ok(status.success())
}

// ============================================================================
// SUBSYSTEM 1: SYSTEM.CLOCK.*
// ============================================================================

/// Parsed NTP synchronization status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NtpStatus {
    pub synced: bool,
    pub server: String,
}

/// Formats a Unix epoch timestamp (seconds) into ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`)
/// using Howard Hinnant's civil-from-days algorithm (pure Rust, zero external crates).
pub fn format_unix_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = y + i64::from(m <= 2);

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Normalizes `date +%Y-%m-%dT%H:%M:%S%z` offsets (`+0530` -> `+05:30`, `-0400` -> `-04:00`).
pub fn normalize_iso8601_offset(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 5 {
        let split = s.len() - 5;
        let tail = &s[split..];
        let b = tail.as_bytes();
        if (b[0] == b'+' || b[0] == b'-')
            && b[1].is_ascii_digit()
            && b[2].is_ascii_digit()
            && b[3].is_ascii_digit()
            && b[4].is_ascii_digit()
        {
            return format!("{}:{}", &s[..split + 3], &s[split + 3..]);
        }
    }
    s.to_owned()
}

/// Extracts an IANA timezone identifier from an `/etc/localtime` symlink target path
/// (e.g. `/usr/share/zoneinfo/America/New_York` -> `Some("America/New_York")`).
pub fn parse_localtime_symlink(target: &str) -> Option<String> {
    let normalized = target.trim().replace('\\', "/");
    let (_, after) = normalized.split_once("zoneinfo/")?;
    let stripped = after
        .strip_prefix("posix/")
        .or_else(|| after.strip_prefix("right/"))
        .unwrap_or(after)
        .trim_matches('/');
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_owned())
    }
}

/// Parses `key=value` output from `timedatectl show` or `timedatectl show-timesync`.
pub fn parse_timedatectl_kv(output: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            map.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    map
}

/// Extracts NTP sync state and upstream server from `timedatectl show` + `show-timesync` outputs.
pub fn parse_timedatectl_ntp(show_out: &str, timesync_out: &str) -> NtpStatus {
    let show = parse_timedatectl_kv(show_out);
    let ts = parse_timedatectl_kv(timesync_out);

    let synced = show
        .get("NTPSynchronized")
        .or_else(|| show.get("Synchronized"))
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "yes" | "true" | "1"));

    let server = ts
        .get("ServerName")
        .filter(|s| !s.is_empty())
        .or_else(|| ts.get("ServerAddress").filter(|s| !s.is_empty()))
        .or_else(|| ts.get("FallbackNTPServers").and_then(|s| s.split_whitespace().next()).map(|_| ts.get("FallbackNTPServers").unwrap()))
        .cloned()
        .unwrap_or_default();

    // If fallback list had multiple space-separated servers, keep the first cleanly.
    let server = server
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_owned();

    NtpStatus { synced, server }
}

/// Parses `chronyc tracking` output into [`NtpStatus`].
pub fn parse_chronyc_tracking(output: &str) -> NtpStatus {
    let mut reference_id = String::new();
    let mut reference_hex = String::new();
    let mut stratum: Option<u32> = None;
    let mut leap_status = String::new();

    for line in output.lines() {
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key_low = key.trim().to_ascii_lowercase();
        let val = val.trim();
        match key_low.as_str() {
            "reference id" => {
                if let Some((hex, rest)) = val.split_once('(') {
                    reference_hex = hex.trim().to_owned();
                    let host = rest.trim_end_matches(')').trim();
                    if !host.is_empty() {
                        reference_id = host.to_owned();
                    }
                } else {
                    reference_hex = val.to_owned();
                }
            }
            "stratum" => {
                stratum = val.parse::<u32>().ok();
            }
            "leap status" => {
                leap_status = val.to_ascii_lowercase();
            }
            _ => {}
        }
    }

    let is_zero_ref = reference_hex == "00000000" || reference_hex.is_empty();
    let leap_ok = !leap_status.is_empty()
        && !leap_status.contains("not synchronised")
        && !leap_status.contains("not synchronized");
    let stratum_ok = stratum.is_some_and(|s| s > 0 && s < 16);
    let synced = leap_ok && stratum_ok && !is_zero_ref;

    let server = if !reference_id.is_empty() {
        reference_id
    } else if !is_zero_ref {
        reference_hex
    } else {
        String::new()
    };

    NtpStatus { synced, server }
}

/// Parses Alpine/OpenRC `/etc/conf.d/ntpd` and extracts the first `-p <host>` server from
/// `NTPD_OPTS=...`, handling single/double quotes and ignoring `#` comments.
pub fn parse_alpine_confd_ntpd_server(content: &str) -> Option<String> {
    let mut server = None;
    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line = trimmed
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(trimmed);
        let Some(raw_rhs) = line.strip_prefix("NTPD_OPTS=") else {
            continue;
        };
        let rhs = raw_rhs.trim_start();
        let opts = if let Some(after_q) = rhs.strip_prefix('"') {
            after_q.split('"').next().unwrap_or("")
        } else if let Some(after_q) = rhs.strip_prefix('\'') {
            after_q.split('\'').next().unwrap_or("")
        } else {
            rhs.split('#').next().unwrap_or("").trim()
        };

        let mut tokens = opts.split_whitespace();
        while let Some(tok) = tokens.next() {
            if tok == "-p" {
                if let Some(next_tok) = tokens.next() {
                    let candidate = next_tok.trim_matches(|c| c == '"' || c == '\'');
                    if !candidate.is_empty() && !candidate.starts_with('-') {
                        server = Some(candidate.to_owned());
                        break;
                    }
                }
            } else if let Some(attached) = tok.strip_prefix("-p") {
                let candidate = attached.trim_matches(|c| c == '"' || c == '\'');
                if !candidate.is_empty() && !candidate.starts_with('-') {
                    server = Some(candidate.to_owned());
                    break;
                }
            }
        }
    }
    server
}

/// Parses `/etc/ntp.conf` and extracts the first non-comment `server <host>` or `pool <host>` entry.
pub fn parse_ntp_conf_server(content: &str) -> Option<String> {
    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(directive) = parts.next() else {
            continue;
        };
        if !directive.eq_ignore_ascii_case("server") && !directive.eq_ignore_ascii_case("pool") {
            continue;
        }
        let mut next = parts.next();
        if matches!(next, Some("-4" | "-6")) {
            next = parts.next();
        }
        if let Some(host) = next {
            let candidate = host.trim_matches(|c| c == '"' || c == '\'');
            if !candidate.is_empty() && !candidate.starts_with('-') {
                return Some(candidate.to_owned());
            }
        }
    }
    None
}

fn resolve_openrc_ntpd_status(
    ntpd_running: bool,
    confd_content: Option<&str>,
    ntp_conf_content: Option<&str>,
) -> NtpStatus {
    if !ntpd_running {
        return NtpStatus::default();
    }
    let server = confd_content
        .and_then(parse_alpine_confd_ntpd_server)
        .or_else(|| ntp_conf_content.and_then(parse_ntp_conf_server))
        .unwrap_or_default();
    NtpStatus {
        synced: true,
        server,
    }
}

fn is_ntpd_process_running() -> bool {
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(comm) = fs::read_to_string(entry.path().join("comm"))
            && comm.trim() == "ntpd"
        {
            return true;
        }
    }
    false
}

fn is_openrc_ntpd_running() -> bool {
    std::path::Path::new("/run/openrc/started/ntpd").exists() || is_ntpd_process_running()
}

fn read_clock_timestamps() -> (String, String) {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let utc = format_unix_utc(unix_secs);

    let local = if command_in_path("date") {
        run_cmd_capture("date", &["+%Y-%m-%dT%H:%M:%S%z"], PROBE_TIMEOUT)
            .ok()
            .filter(|o| o.success)
            .map(|o| normalize_iso8601_offset(&String::from_utf8_lossy(&o.stdout)))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| utc.clone())
    } else {
        utc.clone()
    };

    (utc, local)
}

fn read_host_timezone() -> String {
    if let Ok(content) = fs::read_to_string("/etc/timezone") {
        let tz = content.trim();
        if !tz.is_empty() {
            return tz.to_owned();
        }
    }
    if let Ok(target) = fs::read_link("/etc/localtime")
        && let Some(tz) = parse_localtime_symlink(&target.to_string_lossy())
    {
        return tz;
    }
    if command_in_path("timedatectl")
        && let Ok(out) = run_cmd_capture(
            "timedatectl",
            &["show", "-p", "Timezone", "--value"],
            PROBE_TIMEOUT,
        )
        && out.success
    {
        let tz = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !tz.is_empty() {
            return tz;
        }
    }
    if let Some(tz) = non_empty_env("TZ") {
        let stripped = tz.strip_prefix(':').unwrap_or(&tz).trim();
        if !stripped.is_empty() {
            return stripped.to_owned();
        }
    }
    "UTC".to_owned()
}

fn read_host_ntp_status() -> NtpStatus {
    let mut status = NtpStatus::default();
    let has_timedatectl = command_in_path("timedatectl");
    let has_chronyc = command_in_path("chronyc");

    if has_timedatectl {
        let show_out = run_cmd_capture("timedatectl", &["show"], PROBE_TIMEOUT)
            .ok()
            .filter(|o| o.success)
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let ts_out = run_cmd_capture("timedatectl", &["show-timesync"], PROBE_TIMEOUT)
            .ok()
            .filter(|o| o.success)
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        if !show_out.is_empty() || !ts_out.is_empty() {
            status = parse_timedatectl_ntp(&show_out, &ts_out);
        }
    }

    if (!status.synced || status.server.is_empty())
        && has_chronyc
        && let Ok(out) = run_cmd_capture("chronyc", &["tracking"], PROBE_TIMEOUT)
        && out.success
    {
        let chrony = parse_chronyc_tracking(&String::from_utf8_lossy(&out.stdout));
        if chrony.synced {
            status.synced = true;
        }
        if !chrony.server.is_empty() {
            status.server = chrony.server;
        }
    }

    if !has_timedatectl && !has_chronyc && is_openrc_ntpd_running() {
        let confd = fs::read_to_string("/etc/conf.d/ntpd").ok();
        let ntp_conf = fs::read_to_string("/etc/ntp.conf").ok();
        return resolve_openrc_ntpd_status(true, confd.as_deref(), ntp_conf.as_deref());
    }

    status
}

fn get_clock_namespace(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
) -> Result<NamespaceReadReport, S2Error> {
    let backend = probe.clock.label().to_owned();
    match path.canonical.as_str() {
        "system.clock" => {
            let (utc, local) = read_clock_timestamps();
            let tz = read_host_timezone();
            let ntp = read_host_ntp_status();
            let mut entries = BTreeMap::new();
            entries.insert("utc".into(), json!(utc));
            entries.insert("local".into(), json!(local));
            entries.insert("timezone".into(), json!(tz));
            entries.insert("ntp.synced".into(), json!(ntp.synced));
            entries.insert("ntp.server".into(), json!(ntp.server));
            Ok(NamespaceReadReport {
                namespace: "system.clock".into(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            })
        }
        "system.clock.utc" => {
            let (utc, _) = read_clock_timestamps();
            Ok(NamespaceReadReport {
                namespace: "system.clock.utc".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::DateTime { value: utc },
            })
        }
        "system.clock.local" => {
            let (_, local) = read_clock_timestamps();
            Ok(NamespaceReadReport {
                namespace: "system.clock.local".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::DateTime { value: local },
            })
        }
        "system.clock.timezone" => Ok(NamespaceReadReport {
            namespace: "system.clock.timezone".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Privileged,
            backend,
            value: NamespaceValue::String {
                value: read_host_timezone(),
            },
        }),
        "system.clock.ntp.synced" => Ok(NamespaceReadReport {
            namespace: "system.clock.ntp.synced".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend,
            value: NamespaceValue::Bool {
                value: read_host_ntp_status().synced,
            },
        }),
        "system.clock.ntp.server" => Ok(NamespaceReadReport {
            namespace: "system.clock.ntp.server".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend,
            value: NamespaceValue::String {
                value: read_host_ntp_status().server,
            },
        }),
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("clock property `{other}` is not registered on this host"),
        )),
    }
}

fn is_valid_timezone_token(tz: &str) -> bool {
    !tz.is_empty()
        && !tz.contains("..")
        && !tz.starts_with('/')
        && tz
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b'.'))
}

fn is_valid_host_token(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

fn set_clock_namespace(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    match path.canonical.as_str() {
        "system.clock.timezone" => {
            let tz = args
                .first()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| S2Error::Parse {
                    message: "missing timezone value for `system.clock.timezone`".into(),
                    hint: "Example: `s2 set clock.timezone UTC --dry-run`".into(),
                })?;
            if !is_valid_timezone_token(tz) {
                return Err(S2Error::Query {
                    domain: "system.clock.timezone".into(),
                    message: format!("invalid IANA timezone identifier `{tz}`"),
                    hint: "Expected a valid IANA timezone such as `UTC` or `America/New_York`."
                        .into(),
                });
            }

            let prev_tz = read_host_timezone();
            let native_cmd = format!("timedatectl set-timezone {tz}");
            let backend = probe.clock.label().to_owned();

            if dry_run {
                return Ok(NamespaceReceipt {
                    namespace: "system.clock.timezone".into(),
                    verb: "set".into(),
                    dry_run: true,
                    outcome: "planned_dry_run".into(),
                    backend,
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: Some(json!(prev_tz)),
                    current: Some(json!(tz)),
                    message: format!(
                        "Dry-run plan: would set host timezone -> `{tz}` via `{native_cmd}` (requires elevation)"
                    ),
                    native_action: Some(native_cmd),
                    inspect_cmd: Some("s2 get system.clock.timezone".into()),
                });
            }

            let started = Instant::now();
            if !command_in_path("timedatectl") {
                return Err(S2Error::Adapter(
                    "cannot set timezone: `timedatectl` is not installed on this host".into(),
                ));
            }
            let out = run_cmd_capture("timedatectl", &["set-timezone", tz], CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?;
            let elapsed_ms = started.elapsed().as_millis() as u64;

            if !out.success {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                let auth_err = stderr.to_ascii_lowercase().contains("access denied")
                    || stderr.to_ascii_lowercase().contains("permission denied")
                    || stderr.to_ascii_lowercase().contains("authentication");
                return Ok(NamespaceReceipt {
                    namespace: "system.clock.timezone".into(),
                    verb: "set".into(),
                    dry_run: false,
                    outcome: if auth_err {
                        "elevation_required".into()
                    } else {
                        "failed".into()
                    },
                    backend,
                    elevation_required: true,
                    elapsed_ms,
                    previous: Some(json!(prev_tz)),
                    current: Some(json!(read_host_timezone())),
                    message: if stderr.is_empty() {
                        format!("`{native_cmd}` failed")
                    } else {
                        format!("`{native_cmd}` failed: {stderr}")
                    },
                    native_action: Some(native_cmd),
                    inspect_cmd: Some("s2 get system.clock.timezone".into()),
                });
            }

            Ok(NamespaceReceipt {
                namespace: "system.clock.timezone".into(),
                verb: "set".into(),
                dry_run: false,
                outcome: "applied".into(),
                backend,
                elevation_required: true,
                elapsed_ms,
                previous: Some(json!(prev_tz)),
                current: Some(json!(tz)),
                message: format!("Set host timezone -> `{tz}`"),
                native_action: Some(native_cmd),
                inspect_cmd: Some("s2 get system.clock.timezone".into()),
            })
        }
        "system.clock"
        | "system.clock.utc"
        | "system.clock.local"
        | "system.clock.ntp.synced"
        | "system.clock.ntp.server" => Err(S2Error::Query {
            domain: path.canonical.clone(),
            message: format!("capability `{}` is read-only (`access=ro`)", path.canonical),
            hint: format!("Read it with `s2 get {}`.", path.canonical),
        }),
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("capability `{other}` is not writable on this host"),
        )),
    }
}

fn run_clock_sync(
    probe: &LinuxNamespaceProbe,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let server = args
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    if let Some(srv) = server
        && !is_valid_host_token(srv)
    {
        return Err(S2Error::Query {
            domain: "system.clock.sync".into(),
            message: format!("invalid NTP server host `{srv}`"),
            hint: "Expected a hostname or IP address (e.g. `pool.ntp.org`).".into(),
        });
    }

    let prev = read_host_ntp_status();
    let has_chronyc = command_in_path("chronyc");
    let has_systemctl = command_in_path("systemctl");

    let (program, cmd_args, base_action): (&str, Vec<&str>, String) =
        if probe.clock == ClockBackend::Chronyc || has_chronyc {
            ("chronyc", vec!["makestep"], "chronyc makestep".into())
        } else if probe.clock == ClockBackend::SystemdTimedatectl || has_systemctl {
            (
                "systemctl",
                vec!["restart", "systemd-timesyncd"],
                "systemctl restart systemd-timesyncd".into(),
            )
        } else {
            (
                "chronyc",
                vec!["makestep"],
                "chronyc makestep || systemctl restart systemd-timesyncd".into(),
            )
        };

    let native_action = match server {
        Some(srv) => format!("{base_action} (requested server: {srv})"),
        None => base_action,
    };
    let backend = probe.clock.label().to_owned();

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.clock.sync".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required: true,
            elapsed_ms: 0,
            previous: Some(json!({
                "ntp.synced": prev.synced,
                "ntp.server": prev.server,
            })),
            current: Some(json!({
                "ntp.synced": true,
                "ntp.server": server.unwrap_or(&prev.server),
            })),
            message: match server {
                Some(srv) => format!(
                    "Dry-run plan: would trigger NTP clock sync via `{native_action}` (note: custom server `{srv}` requires NTP daemon config; requires elevation)"
                ),
                None => format!(
                    "Dry-run plan: would trigger NTP clock sync via `{native_action}` (requires elevation)"
                ),
            },
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.clock".into()),
        });
    }

    if !has_chronyc && !has_systemctl {
        return Err(S2Error::Adapter(
            "cannot trigger NTP sync: neither `chronyc` nor `systemctl` (`systemd-timesyncd`) is available on this host".into(),
        ));
    }

    let started = Instant::now();
    let out = run_cmd_capture(program, &cmd_args, CMD_TIMEOUT).map_err(S2Error::Adapter)?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let after = read_host_ntp_status();

    if !out.success {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let auth_err = stderr.to_ascii_lowercase().contains("permission denied")
            || stderr.to_ascii_lowercase().contains("access denied")
            || stderr.to_ascii_lowercase().contains("not authorised")
            || stderr.to_ascii_lowercase().contains("authentication");
        return Ok(NamespaceReceipt {
            namespace: "system.clock.sync".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: if auth_err {
                "elevation_required".into()
            } else {
                "failed".into()
            },
            backend,
            elevation_required: true,
            elapsed_ms,
            previous: Some(json!({
                "ntp.synced": prev.synced,
                "ntp.server": prev.server,
            })),
            current: Some(json!({
                "ntp.synced": after.synced,
                "ntp.server": after.server,
            })),
            message: if stderr.is_empty() {
                format!("NTP sync `{native_action}` failed")
            } else {
                format!("NTP sync `{native_action}` failed: {stderr}")
            },
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.clock".into()),
        });
    }

    Ok(NamespaceReceipt {
        namespace: "system.clock.sync".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend,
        elevation_required: true,
        elapsed_ms,
        previous: Some(json!({
            "ntp.synced": prev.synced,
            "ntp.server": prev.server,
        })),
        current: Some(json!({
            "ntp.synced": after.synced,
            "ntp.server": after.server,
        })),
        message: match server {
            Some(srv) => format!(
                "Triggered NTP clock resynchronization via `{program}` (server hint `{srv}`)"
            ),
            None => format!("Triggered NTP clock resynchronization via `{program}`"),
        },
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.clock".into()),
    })
}

// ============================================================================
// SUBSYSTEM 2: SYSTEM.AUDIO.* (PIPEWIRE / PULSEAUDIO / WIREPLUMBER)
// ============================================================================

/// Parsed `pactl info` default sink/source names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PactlDefaults {
    pub default_sink: String,
    pub default_source: String,
}

/// Converts a human-readable device name into a deterministic lowercase `[a-z0-9-]` slug.
pub fn slugify_audio_id(raw: &str) -> String {
    let mut slug = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "audio-device".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn allocate_unique_slug(base: &str, used: &mut HashMap<String, usize>) -> String {
    let key = slugify_audio_id(base);
    let count = used.entry(key.clone()).or_insert(0);
    *count += 1;
    if *count == 1 {
        key
    } else {
        format!("{key}-{}", *count)
    }
}

/// Parses `pactl info` for `Default Sink:` and `Default Source:`.
pub fn parse_pactl_info(output: &str) -> PactlDefaults {
    let mut defaults = PactlDefaults::default();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Default Sink:") {
            defaults.default_sink = rest.trim().to_owned();
        } else if let Some(rest) = trimmed.strip_prefix("Default Source:") {
            defaults.default_source = rest.trim().to_owned();
        }
    }
    defaults
}

fn parse_pactl_volume_line(line: &str) -> Option<f64> {
    // Example: `front-left: 42598 /  65% / -11.22 dB,   front-right: 42598 /  65% / -11.22 dB`
    let mut sum = 0.0_f64;
    let mut count = 0_u32;
    for token in line.split(|c: char| c.is_whitespace() || c == ',' || c == '/') {
        let t = token.trim();
        if let Some(pct_str) = t.strip_suffix('%')
            && let Ok(pct) = pct_str.trim().parse::<f64>()
        {
            sum += pct;
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    let avg = (sum / f64::from(count)) / 100.0;
    let clamped = avg.clamp(0.0, 1.0);
    Some((clamped * 100.0).round() / 100.0)
}

/// Parses a `pactl` `Sample Specification:` value such as `"float32le 2ch 48000Hz"` or
/// `"s16le 6ch 48000Hz"` into `(Option<channels>, Option<sample_rate_hz>)`.
pub fn parse_pactl_sample_spec(raw: &str) -> (Option<u8>, Option<u32>) {
    let mut channels = None;
    let mut sample_rate_hz = None;
    for tok in raw.split_whitespace() {
        let lower = tok.trim().to_ascii_lowercase();
        if let Some(ch_str) = lower.strip_suffix("ch")
            && let Ok(ch) = ch_str.parse::<u8>()
            && ch > 0
        {
            channels = Some(ch);
        } else if let Some(hz_str) = lower.strip_suffix("hz")
            && let Ok(hz) = hz_str.parse::<u32>()
            && hz > 0
        {
            sample_rate_hz = Some(hz);
        }
    }
    (channels, sample_rate_hz)
}

fn parse_pactl_channel_map_count(raw: &str) -> Option<u8> {
    let count = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("n/a"))
        .count();
    u8::try_from(count).ok().filter(|&n| n > 0)
}

#[derive(Default)]
struct RawPactlBlock {
    native_id: String,
    description: String,
    state: String,
    muted: bool,
    volume: f64,
    channels: Option<u8>,
    channel_map_count: Option<u8>,
    sample_rate_hz: Option<u32>,
    monitor_of_sink: Option<String>,
    active_port: Option<String>,
    unavailable_ports: BTreeSet<String>,
}

fn parse_pactl_blocks(output: &str, header_prefix: &str) -> Vec<RawPactlBlock> {
    let mut blocks = Vec::new();
    let mut current: Option<RawPactlBlock> = None;
    let mut in_ports = false;
    let mut in_properties = false;

    for raw_line in output.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with(header_prefix) {
            if let Some(prev) = current.take()
                && !prev.native_id.is_empty()
            {
                blocks.push(prev);
            }
            current = Some(RawPactlBlock {
                volume: 1.0,
                ..RawPactlBlock::default()
            });
            in_ports = false;
            in_properties = false;
            continue;
        }

        let Some(block) = current.as_mut() else {
            continue;
        };

        // Top-level fields in `pactl list` are indented with a single tab (or <= 2 spaces).
        let indent = raw_line.len() - raw_line.trim_start_matches(['\t', ' ']).len();
        if indent <= 1 && trimmed == "Ports:" {
            in_ports = true;
            in_properties = false;
            continue;
        }
        if indent <= 1 && trimmed == "Properties:" {
            in_properties = true;
            in_ports = false;
            continue;
        }
        if indent <= 1 && trimmed.ends_with(':') {
            in_ports = false;
            in_properties = false;
            continue;
        }

        if in_ports {
            if trimmed.to_ascii_lowercase().contains("not available")
                && let Some((port_name, _)) = trimmed.split_once(':')
            {
                block.unavailable_ports.insert(port_name.trim().to_owned());
            }
            continue;
        }
        if in_properties {
            continue;
        }

        if let Some(val) = trimmed.strip_prefix("Name:") {
            block.native_id = val.trim().to_owned();
        } else if let Some(val) = trimmed.strip_prefix("Description:") {
            block.description = val.trim().to_owned();
        } else if let Some(val) = trimmed.strip_prefix("State:") {
            block.state = val.trim().to_owned();
        } else if let Some(val) = trimmed.strip_prefix("Mute:") {
            block.muted = val.trim().eq_ignore_ascii_case("yes");
        } else if let Some(val) = trimmed.strip_prefix("Volume:") {
            if let Some(v) = parse_pactl_volume_line(val) {
                block.volume = v;
            }
        } else if let Some(val) = trimmed.strip_prefix("Sample Specification:") {
            let (ch, sr) = parse_pactl_sample_spec(val);
            if ch.is_some() {
                block.channels = ch;
            }
            if sr.is_some() {
                block.sample_rate_hz = sr;
            }
        } else if let Some(val) = trimmed.strip_prefix("Channel Map:") {
            if let Some(cnt) = parse_pactl_channel_map_count(val) {
                block.channel_map_count = Some(cnt);
            }
        } else if let Some(val) = trimmed.strip_prefix("Monitor of Sink:") {
            let v = val.trim();
            if !v.is_empty() && !v.eq_ignore_ascii_case("n/a") {
                block.monitor_of_sink = Some(v.to_owned());
            }
        } else if let Some(val) = trimmed.strip_prefix("Active Port:") {
            let v = val.trim();
            if !v.is_empty() && !v.eq_ignore_ascii_case("n/a") {
                block.active_port = Some(v.to_owned());
            }
        }
    }

    if let Some(prev) = current
        && !prev.native_id.is_empty()
    {
        blocks.push(prev);
    }

    blocks
}

/// Parses `pactl list sinks` and `pactl list sources` output (plus `pactl info` defaults)
/// into deterministic [`AudioDeviceRecord`] entries, skipping `.monitor` recording sources
/// and deduplicating slug IDs with `-2`, `-3`, etc.
pub fn parse_pactl_devices(
    sinks_out: &str,
    sources_out: &str,
    defaults: &PactlDefaults,
) -> Vec<AudioDeviceRecord> {
    let mut used_slugs: HashMap<String, usize> = HashMap::new();
    let mut records = Vec::new();

    for block in parse_pactl_blocks(sinks_out, "Sink #") {
        let name = if block.description.is_empty() {
            block.native_id.clone()
        } else {
            block.description.clone()
        };
        let id = allocate_unique_slug(&name, &mut used_slugs);
        let port_unavail = block
            .active_port
            .as_ref()
            .is_some_and(|p| block.unavailable_ports.contains(p));
        let connected = !port_unavail && !block.state.eq_ignore_ascii_case("INVALID");
        let is_default = !defaults.default_sink.is_empty()
            && block.native_id == defaults.default_sink;
        let channels = block.channels.or(block.channel_map_count).unwrap_or(2);
        let layout = AudioChannelLayout::from_channel_count(channels)
            .as_str()
            .to_owned();
        let sample_rate_hz = block.sample_rate_hz.unwrap_or(48_000);

        records.push(AudioDeviceRecord {
            id,
            native_id: block.native_id,
            name,
            direction: AudioDirection::Playback,
            is_default,
            connected,
            volume: block.volume,
            muted: block.muted,
            channels,
            layout,
            sample_rate_hz,
        });
    }

    for block in parse_pactl_blocks(sources_out, "Source #") {
        // Skip monitor sources (loopback captures of playback sinks).
        if block.native_id.ends_with(".monitor") || block.monitor_of_sink.is_some() {
            continue;
        }
        let name = if block.description.is_empty() {
            block.native_id.clone()
        } else {
            block.description.clone()
        };
        let id = allocate_unique_slug(&name, &mut used_slugs);
        let port_unavail = block
            .active_port
            .as_ref()
            .is_some_and(|p| block.unavailable_ports.contains(p));
        let connected = !port_unavail && !block.state.eq_ignore_ascii_case("INVALID");
        let is_default = !defaults.default_source.is_empty()
            && block.native_id == defaults.default_source;
        let channels = block.channels.or(block.channel_map_count).unwrap_or(2);
        let layout = AudioChannelLayout::from_channel_count(channels)
            .as_str()
            .to_owned();
        let sample_rate_hz = block.sample_rate_hz.unwrap_or(48_000);

        records.push(AudioDeviceRecord {
            id,
            native_id: block.native_id,
            name,
            direction: AudioDirection::Recording,
            is_default,
            connected,
            volume: block.volume,
            muted: block.muted,
            channels,
            layout,
            sample_rate_hz,
        });
    }

    records
}

/// Parses WirePlumber `wpctl status` output into [`AudioDeviceRecord`] entries.
pub fn parse_wpctl_status(output: &str) -> Vec<AudioDeviceRecord> {
    let mut records = Vec::new();
    let mut used_slugs: HashMap<String, usize> = HashMap::new();
    let mut in_audio = false;
    let mut section: Option<AudioDirection> = None;

    for raw_line in output.lines() {
        let cleaned = raw_line
            .trim_start_matches(['│', '├', '└', '─', ' ', '\t'])
            .trim();
        if cleaned.is_empty() {
            continue;
        }
        if cleaned == "Audio" {
            in_audio = true;
            section = None;
            continue;
        }
        if matches!(cleaned, "Video" | "Settings" | "Filters" | "Streams") {
            in_audio = false;
            section = None;
            continue;
        }
        if !in_audio {
            continue;
        }
        if cleaned == "Sinks:" {
            section = Some(AudioDirection::Playback);
            continue;
        }
        if cleaned == "Sources:" {
            section = Some(AudioDirection::Recording);
            continue;
        }
        if cleaned.ends_with(':') {
            section = None;
            continue;
        }

        let Some(direction) = section else {
            continue;
        };

        let (is_default, rest) = if let Some(after_star) = cleaned.strip_prefix('*') {
            (true, after_star.trim())
        } else {
            (false, cleaned)
        };

        let Some((node_id_str, after_dot)) = rest.split_once('.') else {
            continue;
        };
        let node_id = node_id_str.trim();
        if node_id.is_empty() || !node_id.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }

        let (name_part, meta_part) = match after_dot.split_once("[vol:") {
            Some((n, m)) => (n.trim(), Some(m.trim_end_matches(']').trim())),
            None => (after_dot.trim(), None),
        };
        if name_part.is_empty() {
            continue;
        }
        if direction == AudioDirection::Recording
            && name_part.to_ascii_lowercase().starts_with("monitor of ")
        {
            continue;
        }

        let mut volume = 1.0_f64;
        let mut muted = false;
        if let Some(meta) = meta_part {
            if meta.to_ascii_uppercase().contains("MUTED") {
                muted = true;
            }
            if let Some(vol_tok) = meta.split_whitespace().next()
                && let Ok(v) = vol_tok.parse::<f64>()
            {
                volume = (v.clamp(0.0, 1.0) * 100.0).round() / 100.0;
            }
        }

        let id = allocate_unique_slug(name_part, &mut used_slugs);
        let (channels, layout) = match direction {
            AudioDirection::Playback => (2, "stereo".to_owned()),
            AudioDirection::Recording => (1, "mono".to_owned()),
        };
        records.push(AudioDeviceRecord {
            id,
            native_id: node_id.to_owned(),
            name: name_part.to_owned(),
            direction,
            is_default,
            connected: true,
            volume,
            muted,
            channels,
            layout,
            sample_rate_hz: 48_000,
        });
    }

    records
}

fn read_audio_devices_pactl() -> Result<Vec<AudioDeviceRecord>, String> {
    let info_out = run_cmd_capture("pactl", &["info"], PROBE_TIMEOUT)?;
    if !info_out.success {
        return Err(format!(
            "pactl info failed: {}",
            String::from_utf8_lossy(&info_out.stderr).trim()
        ));
    }
    let sinks_out = run_cmd_capture("pactl", &["list", "sinks"], PROBE_TIMEOUT)?;
    if !sinks_out.success {
        return Err(format!(
            "pactl list sinks failed: {}",
            String::from_utf8_lossy(&sinks_out.stderr).trim()
        ));
    }
    let sources_out = run_cmd_capture("pactl", &["list", "sources"], PROBE_TIMEOUT)?;
    if !sources_out.success {
        return Err(format!(
            "pactl list sources failed: {}",
            String::from_utf8_lossy(&sources_out.stderr).trim()
        ));
    }
    let defaults = parse_pactl_info(&String::from_utf8_lossy(&info_out.stdout));
    Ok(parse_pactl_devices(
        &String::from_utf8_lossy(&sinks_out.stdout),
        &String::from_utf8_lossy(&sources_out.stdout),
        &defaults,
    ))
}

fn read_audio_devices_wpctl() -> Result<Vec<AudioDeviceRecord>, String> {
    let status_out = run_cmd_capture("wpctl", &["status"], PROBE_TIMEOUT)?;
    if !status_out.success {
        return Err(format!(
            "wpctl status failed: {}",
            String::from_utf8_lossy(&status_out.stderr).trim()
        ));
    }
    Ok(parse_wpctl_status(&String::from_utf8_lossy(
        &status_out.stdout,
    )))
}

fn read_audio_devices_for_backend(
    probe: &LinuxNamespaceProbe,
    host: &str,
    ns: &str,
) -> Result<Vec<AudioDeviceRecord>, S2Error> {
    match probe.audio {
        AudioBackend::None => Err(capability_unavailable(
            probe,
            host,
            ns,
            "no reachable PipeWire or PulseAudio server with active endpoints on this host",
        )),
        AudioBackend::PulsePactl => read_audio_devices_pactl().map_err(S2Error::Adapter),
        AudioBackend::WirePlumber => read_audio_devices_wpctl().map_err(S2Error::Adapter),
    }
}

/// Finds an audio device by slug `id`, `native_id`, or `name` (case-insensitive).
pub fn find_audio_device<'a>(
    devices: &'a [AudioDeviceRecord],
    direction: Option<AudioDirection>,
    query: &str,
) -> Option<&'a AudioDeviceRecord> {
    let q = query.trim();
    devices.iter().find(|d| {
        direction.is_none_or(|dir| d.direction == dir)
            && (d.id.eq_ignore_ascii_case(q)
                || d.native_id.eq_ignore_ascii_case(q)
                || d.name.eq_ignore_ascii_case(q))
    })
}

fn default_device(
    devices: &[AudioDeviceRecord],
    direction: AudioDirection,
) -> Option<&AudioDeviceRecord> {
    devices
        .iter()
        .find(|d| d.direction == direction && d.is_default)
        .or_else(|| devices.iter().find(|d| d.direction == direction))
}

/// Parses a volume token (`0.0..=1.0` or `0%..=100%`) into normalized `0.0..=1.0`.
pub fn parse_volume_token(ns: &str, raw: &str) -> Result<f64, S2Error> {
    let trimmed = raw.trim();
    let val = if let Some(pct_str) = trimmed.strip_suffix('%') {
        let pct: f64 = pct_str.trim().parse().map_err(|_| S2Error::Query {
            domain: ns.to_owned(),
            message: format!("invalid percentage `{raw}` for `{ns}`"),
            hint: "Expected `0.0..=1.0` (e.g. `0.5`) or percentage `0%..=100%` (e.g. `50%`)."
                .into(),
        })?;
        if !pct.is_finite() || !(0.0..=100.0).contains(&pct) {
            return Err(S2Error::Query {
                domain: ns.to_owned(),
                message: format!("percentage `{raw}` out of range for `{ns}`"),
                hint: "Expected a percentage between `0%` and `100%`.".into(),
            });
        }
        (pct / 100.0 * 100.0).round() / 100.0
    } else {
        let v: f64 = trimmed.parse().map_err(|_| S2Error::Query {
            domain: ns.to_owned(),
            message: format!("invalid float `{raw}` for `{ns}`"),
            hint: "Expected `0.0..=1.0` (e.g. `0.5`) or percentage `50%`.".into(),
        })?;
        if !v.is_finite() || !(0.0..=1.0).contains(&v) {
            return Err(S2Error::Query {
                domain: ns.to_owned(),
                message: format!("value `{raw}` out of range for `{ns}`"),
                hint: "Expected a float in `0.0..=1.0` (e.g. `0.0`, `0.5`, `1.0`) or `50%`.".into(),
            });
        }
        (v * 100.0).round() / 100.0
    };
    Ok(val)
}

/// Parses a mute token (`true|false|1|0|yes|no|on|off|toggle`).
pub fn parse_mute_token(ns: &str, raw: &str, current: bool) -> Result<bool, S2Error> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        "toggle" => Ok(!current),
        _ => Err(S2Error::Query {
            domain: ns.to_owned(),
            message: format!("invalid mute value `{raw}` for `{ns}`"),
            hint: "Expected `true`, `false`, `on`, `off`, or `toggle`.".into(),
        }),
    }
}

fn get_audio_device_item(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
    col: &str,
    item_key: &str,
) -> Result<NamespaceReadReport, S2Error> {
    let devices = read_audio_devices_for_backend(probe, host, &path.canonical)?;
    let dir = match col {
        "system.audio.devices.playback" => Some(AudioDirection::Playback),
        "system.audio.devices.recording" => Some(AudioDirection::Recording),
        _ => None,
    };
    let dev = find_audio_device(&devices, dir, item_key).ok_or_else(|| S2Error::NotFound {
        domain: col.to_owned(),
        id: item_key.to_owned(),
    })?;
    let backend = probe.audio.label().to_owned();

    match path.member.as_deref() {
        None => {
            let mut entries = BTreeMap::new();
            entries.insert("id".into(), json!(dev.id));
            entries.insert("native_id".into(), json!(dev.native_id));
            entries.insert("name".into(), json!(dev.name));
            entries.insert("direction".into(), json!(dev.direction));
            entries.insert("is_default".into(), json!(dev.is_default));
            entries.insert("connected".into(), json!(dev.connected));
            entries.insert("volume".into(), json!(dev.volume));
            entries.insert("muted".into(), json!(dev.muted));
            entries.insert("channels".into(), json!(dev.channels));
            entries.insert("layout".into(), json!(dev.layout));
            entries.insert("sample_rate_hz".into(), json!(dev.sample_rate_hz));
            Ok(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            })
        }
        Some("volume") => Ok(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::Float { value: dev.volume },
        }),
        Some("muted") => Ok(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::Bool { value: dev.muted },
        }),
        Some(other) => Err(capability_unavailable(
            probe,
            host,
            &path.canonical,
            format!(
                "audio device item `{item_key}` does not expose property `{other}` (supported: volume, muted)"
            ),
        )),
    }
}

fn get_audio_namespace(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
) -> Result<NamespaceReadReport, S2Error> {
    let devices = read_audio_devices_for_backend(probe, host, &path.canonical)?;
    let backend = probe.audio.label().to_owned();
    let playback = default_device(&devices, AudioDirection::Playback);
    let recording = default_device(&devices, AudioDirection::Recording);

    match path.canonical.as_str() {
        "system.audio" => {
            let mut entries = BTreeMap::new();
            entries.insert("volume".into(), json!(playback.map_or(0.0, |d| d.volume)));
            entries.insert("muted".into(), json!(playback.is_some_and(|d| d.muted)));
            entries.insert(
                "device.playback".into(),
                json!(playback.map_or("", |d| d.id.as_str())),
            );
            entries.insert(
                "device.recording".into(),
                json!(recording.map_or("", |d| d.id.as_str())),
            );
            entries.insert("devices_count".into(), json!(devices.len()));
            Ok(NamespaceReadReport {
                namespace: "system.audio".into(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Subtree { entries },
            })
        }
        "system.audio.volume" => {
            let dev = playback.ok_or_else(|| {
                S2Error::Adapter("no default playback audio device available".into())
            })?;
            Ok(NamespaceReadReport {
                namespace: "system.audio.volume".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Float { value: dev.volume },
            })
        }
        "system.audio.muted" => {
            let dev = playback.ok_or_else(|| {
                S2Error::Adapter("no default playback audio device available".into())
            })?;
            Ok(NamespaceReadReport {
                namespace: "system.audio.muted".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Bool { value: dev.muted },
            })
        }
        "system.audio.device.playback" => Ok(NamespaceReadReport {
            namespace: "system.audio.device.playback".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::String {
                value: playback.map_or_else(String::new, |d| d.id.clone()),
            },
        }),
        "system.audio.device.recording" => Ok(NamespaceReadReport {
            namespace: "system.audio.device.recording".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::String {
                value: recording.map_or_else(String::new, |d| d.id.clone()),
            },
        }),
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("audio capability `{other}` is not registered on this host"),
        )),
    }
}

/// Pure planner for audio device item mutations (also used directly in unit tests).
pub fn plan_audio_device_item_set(
    backend: AudioBackend,
    path: &NamespacePath,
    dev: &AudioDeviceRecord,
    args: &[String],
    dry_run: bool,
) -> Result<(NamespaceReceipt, &'static str, Vec<String>), S2Error> {
    let raw_val = args.first().ok_or_else(|| S2Error::Parse {
        message: format!("missing value for `set {}`", path.canonical),
        hint: format!("Example: `s2 set {} 0.5`", path.canonical),
    })?;

    let is_sink = dev.direction == AudioDirection::Playback;
    let outcome = if dry_run {
        "planned_dry_run"
    } else {
        "applied"
    };

    match path.member.as_deref() {
        Some("volume") => {
            let level = parse_volume_token(&path.canonical, raw_val)?;
            let pct = (level * 100.0).round() as u32;
            let (prog, cmd_args) = match backend {
                AudioBackend::WirePlumber => (
                    "wpctl",
                    vec![
                        "set-volume".into(),
                        dev.native_id.clone(),
                        format!("{level:.2}"),
                    ],
                ),
                _ => (
                    "pactl",
                    vec![
                        if is_sink {
                            "set-sink-volume".into()
                        } else {
                            "set-source-volume".into()
                        },
                        dev.native_id.clone(),
                        format!("{pct}%"),
                    ],
                ),
            };
            let native_action = format!("{prog} {}", cmd_args.join(" "));
            let receipt = NamespaceReceipt {
                namespace: path.canonical.clone(),
                verb: "set".into(),
                dry_run,
                outcome: outcome.into(),
                backend: backend.label().into(),
                elevation_required: false,
                elapsed_ms: 0,
                previous: Some(json!(dev.volume)),
                current: Some(json!(level)),
                message: format!(
                    "{} volume for `{}` ({}) -> {:.2}",
                    if dry_run { "Dry-run plan: would set" } else { "Set" },
                    dev.id,
                    dev.name,
                    level
                ),
                native_action: Some(native_action),
                inspect_cmd: Some(format!("s2 get {}", path.canonical)),
            };
            Ok((receipt, prog, cmd_args))
        }
        Some("muted") => {
            let muted = parse_mute_token(&path.canonical, raw_val, dev.muted)?;
            let flag = if muted { "1" } else { "0" };
            let (prog, cmd_args) = match backend {
                AudioBackend::WirePlumber => (
                    "wpctl",
                    vec!["set-mute".into(), dev.native_id.clone(), flag.into()],
                ),
                _ => (
                    "pactl",
                    vec![
                        if is_sink {
                            "set-sink-mute".into()
                        } else {
                            "set-source-mute".into()
                        },
                        dev.native_id.clone(),
                        flag.into(),
                    ],
                ),
            };
            let native_action = format!("{prog} {}", cmd_args.join(" "));
            let receipt = NamespaceReceipt {
                namespace: path.canonical.clone(),
                verb: "set".into(),
                dry_run,
                outcome: outcome.into(),
                backend: backend.label().into(),
                elevation_required: false,
                elapsed_ms: 0,
                previous: Some(json!(dev.muted)),
                current: Some(json!(muted)),
                message: format!(
                    "{} mute state for `{}` ({}) -> {muted}",
                    if dry_run { "Dry-run plan: would set" } else { "Set" },
                    dev.id,
                    dev.name
                ),
                native_action: Some(native_action),
                inspect_cmd: Some(format!("s2 get {}", path.canonical)),
            };
            Ok((receipt, prog, cmd_args))
        }
        _ => Err(S2Error::Query {
            domain: path.canonical.clone(),
            message: "only `.volume` and `.muted` are writable on audio device items".into(),
            hint: format!("Try `s2 set {}/{}.volume 0.5`.", path.collection.as_deref().unwrap_or("system.audio.devices.playback"), dev.id),
        }),
    }
}

fn set_audio_device_item(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
    col: &str,
    item_key: &str,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let devices = read_audio_devices_for_backend(probe, host, &path.canonical)?;
    let dir = match col {
        "system.audio.devices.playback" => Some(AudioDirection::Playback),
        "system.audio.devices.recording" => Some(AudioDirection::Recording),
        _ => None,
    };
    let dev = find_audio_device(&devices, dir, item_key).ok_or_else(|| S2Error::NotFound {
        domain: col.to_owned(),
        id: item_key.to_owned(),
    })?;

    let (mut receipt, prog, cmd_args) =
        plan_audio_device_item_set(probe.audio, path, dev, args, dry_run)?;
    if dry_run {
        return Ok(receipt);
    }

    let started = Instant::now();
    let refs: Vec<&str> = cmd_args.iter().map(String::as_str).collect();
    let out = run_cmd_capture(prog, &refs, CMD_TIMEOUT).map_err(S2Error::Adapter)?;
    receipt.elapsed_ms = started.elapsed().as_millis() as u64;
    if !out.success {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(S2Error::Adapter(format!(
            "`{prog} {}` failed: {stderr}",
            cmd_args.join(" ")
        )));
    }
    Ok(receipt)
}

fn set_audio_namespace(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if probe.audio == AudioBackend::None {
        return Err(capability_unavailable(
            probe,
            host,
            &path.canonical,
            "no reachable PipeWire or PulseAudio server with active endpoints on this host",
        ));
    }

    let backend_label = probe.audio.label().to_owned();
    let outcome = if dry_run {
        "planned_dry_run"
    } else {
        "applied"
    };

    match path.canonical.as_str() {
        "system.audio.volume" => {
            let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing float level for `system.audio.volume`".into(),
                hint: "Example: `s2 set audio.volume 0.5` or `s2 set audio.volume 50%`".into(),
            })?;
            let level = parse_volume_token("system.audio.volume", raw_val)?;
            let pct = (level * 100.0).round() as u32;
            let prev = read_audio_devices_for_backend(probe, host, &path.canonical)
                .ok()
                .and_then(|devs| default_device(&devs, AudioDirection::Playback).map(|d| d.volume));

            let (prog, cmd_args): (&str, Vec<String>) = match probe.audio {
                AudioBackend::WirePlumber => (
                    "wpctl",
                    vec![
                        "set-volume".into(),
                        "@DEFAULT_AUDIO_SINK@".into(),
                        format!("{level:.2}"),
                    ],
                ),
                _ => (
                    "pactl",
                    vec![
                        "set-sink-volume".into(),
                        "@DEFAULT_SINK@".into(),
                        format!("{pct}%"),
                    ],
                ),
            };
            let native_action = format!("{prog} {}", cmd_args.join(" "));
            if !dry_run {
                let started = Instant::now();
                let refs: Vec<&str> = cmd_args.iter().map(String::as_str).collect();
                let out = run_cmd_capture(prog, &refs, CMD_TIMEOUT).map_err(S2Error::Adapter)?;
                if !out.success {
                    return Err(S2Error::Adapter(format!(
                        "`{native_action}` failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    )));
                }
                return Ok(NamespaceReceipt {
                    namespace: "system.audio.volume".into(),
                    verb: "set".into(),
                    dry_run: false,
                    outcome: "applied".into(),
                    backend: backend_label,
                    elevation_required: false,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    previous: prev.map(|v| json!(v)),
                    current: Some(json!(level)),
                    message: format!("Set master audio volume -> {level:.2}"),
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get system.audio.volume".into()),
                });
            }
            Ok(NamespaceReceipt {
                namespace: "system.audio.volume".into(),
                verb: "set".into(),
                dry_run: true,
                outcome: outcome.into(),
                backend: backend_label,
                elevation_required: false,
                elapsed_ms: 0,
                previous: prev.map(|v| json!(v)),
                current: Some(json!(level)),
                message: format!("Dry-run plan: would set master audio volume -> {level:.2}"),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.audio.volume".into()),
            })
        }
        "system.audio.muted" => {
            let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing boolean for `system.audio.muted`".into(),
                hint: "Example: `s2 set audio.muted true` or `s2 set audio.muted toggle`".into(),
            })?;
            let prev = read_audio_devices_for_backend(probe, host, &path.canonical)
                .ok()
                .and_then(|devs| default_device(&devs, AudioDirection::Playback).map(|d| d.muted));
            let muted = parse_mute_token("system.audio.muted", raw_val, prev.unwrap_or(false))?;
            let flag = if muted { "1" } else { "0" };

            let (prog, cmd_args): (&str, Vec<String>) = match probe.audio {
                AudioBackend::WirePlumber => (
                    "wpctl",
                    vec![
                        "set-mute".into(),
                        "@DEFAULT_AUDIO_SINK@".into(),
                        flag.into(),
                    ],
                ),
                _ => (
                    "pactl",
                    vec![
                        "set-sink-mute".into(),
                        "@DEFAULT_SINK@".into(),
                        flag.into(),
                    ],
                ),
            };
            let native_action = format!("{prog} {}", cmd_args.join(" "));
            if !dry_run {
                let started = Instant::now();
                let refs: Vec<&str> = cmd_args.iter().map(String::as_str).collect();
                let out = run_cmd_capture(prog, &refs, CMD_TIMEOUT).map_err(S2Error::Adapter)?;
                if !out.success {
                    return Err(S2Error::Adapter(format!(
                        "`{native_action}` failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    )));
                }
                return Ok(NamespaceReceipt {
                    namespace: "system.audio.muted".into(),
                    verb: "set".into(),
                    dry_run: false,
                    outcome: "applied".into(),
                    backend: backend_label,
                    elevation_required: false,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    previous: prev.map(|v| json!(v)),
                    current: Some(json!(muted)),
                    message: format!("Set master audio mute -> {muted}"),
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get system.audio.muted".into()),
                });
            }
            Ok(NamespaceReceipt {
                namespace: "system.audio.muted".into(),
                verb: "set".into(),
                dry_run: true,
                outcome: outcome.into(),
                backend: backend_label,
                elevation_required: false,
                elapsed_ms: 0,
                previous: prev.map(|v| json!(v)),
                current: Some(json!(muted)),
                message: format!("Dry-run plan: would set master audio mute -> {muted}"),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.audio.muted".into()),
            })
        }
        "system.audio.device.playback" | "system.audio.device.recording" => {
            let is_playback = path.canonical == "system.audio.device.playback";
            let dir = if is_playback {
                AudioDirection::Playback
            } else {
                AudioDirection::Recording
            };
            let target = args.first().ok_or_else(|| S2Error::Parse {
                message: format!("missing device id for `{}`", path.canonical),
                hint: format!(
                    "List IDs with `s2 audio.devices.{} select id,name`.",
                    dir.as_str()
                ),
            })?;

            let devices = read_audio_devices_for_backend(probe, host, &path.canonical).ok();
            let prev_id = devices
                .as_ref()
                .and_then(|devs| default_device(devs, dir).map(|d| d.id.clone()));

            let (resolved_id, resolved_native) = if let Some(ref devs) = devices {
                let dev = find_audio_device(devs, Some(dir), target).ok_or_else(|| {
                    S2Error::NotFound {
                        domain: format!("system.audio.devices.{}", dir.as_str()),
                        id: target.clone(),
                    }
                })?;
                (dev.id.clone(), dev.native_id.clone())
            } else if dry_run {
                (target.clone(), target.clone())
            } else {
                return Err(S2Error::Adapter(
                    "failed to enumerate audio devices to resolve target endpoint".into(),
                ));
            };

            let (prog, cmd_args): (&str, Vec<String>) = match probe.audio {
                AudioBackend::WirePlumber => (
                    "wpctl",
                    vec!["set-default".into(), resolved_native.clone()],
                ),
                _ => (
                    "pactl",
                    vec![
                        if is_playback {
                            "set-default-sink".into()
                        } else {
                            "set-default-source".into()
                        },
                        resolved_native.clone(),
                    ],
                ),
            };
            let native_action = format!("{prog} {}", cmd_args.join(" "));
            if !dry_run {
                let started = Instant::now();
                let refs: Vec<&str> = cmd_args.iter().map(String::as_str).collect();
                let out = run_cmd_capture(prog, &refs, CMD_TIMEOUT).map_err(S2Error::Adapter)?;
                if !out.success {
                    return Err(S2Error::Adapter(format!(
                        "`{native_action}` failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    )));
                }
                return Ok(NamespaceReceipt {
                    namespace: path.canonical.clone(),
                    verb: "set".into(),
                    dry_run: false,
                    outcome: "applied".into(),
                    backend: backend_label,
                    elevation_required: false,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    previous: prev_id.map(|v| json!(v)),
                    current: Some(json!(resolved_id)),
                    message: format!("Set default {} device -> `{resolved_id}`", dir.as_str()),
                    native_action: Some(native_action),
                    inspect_cmd: Some(format!("s2 get {}", path.canonical)),
                });
            }
            Ok(NamespaceReceipt {
                namespace: path.canonical.clone(),
                verb: "set".into(),
                dry_run: true,
                outcome: outcome.into(),
                backend: backend_label,
                elevation_required: false,
                elapsed_ms: 0,
                previous: prev_id.map(|v| json!(v)),
                current: Some(json!(resolved_id)),
                message: format!(
                    "Dry-run plan: would set default {} device -> `{resolved_id}`",
                    dir.as_str()
                ),
                native_action: Some(native_action),
                inspect_cmd: Some(format!("s2 get {}", path.canonical)),
            })
        }
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("audio capability `{other}` is not writable on this host"),
        )),
    }
}

// ============================================================================
// SUBSYSTEM 2B: REAL-TIME AUDIO CAPTURE TAP (PIPEWIRE / PULSEAUDIO MONITOR)
// ============================================================================

/// Selected Linux CLI PCM capture tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioCaptureTool {
    /// PulseAudio / PipeWire-Pulse `parec` (primary, works on both PulseAudio and PipeWire).
    Parec,
    /// Native PipeWire `pw-record` fallback.
    PwRecord,
}

/// Resolves the PulseAudio / PipeWire capture device name for a target audio endpoint.
///
/// - [`AudioDirection::Playback`]: appends `.monitor` (avoiding duplicate `.monitor.monitor`).
/// - [`AudioDirection::Recording`]: uses the raw `native_id`.
pub fn resolve_capture_target_name(native_id: &str, direction: AudioDirection) -> String {
    let trimmed = native_id.trim();
    match direction {
        AudioDirection::Playback => {
            if trimmed.ends_with(".monitor") {
                trimmed.to_owned()
            } else {
                format!("{trimmed}.monitor")
            }
        }
        AudioDirection::Recording => trimmed.to_owned(),
    }
}

/// Decodes raw little-endian 32-bit float PCM bytes into `f32` samples.
///
/// Trailing incomplete bytes (< 4) are ignored, and non-finite samples (`NaN` / `±inf`) are
/// sanitized to `0.0` so downstream FFT processing stays numerically stable.
pub fn decode_f32le_pcm_bytes(bytes: &[u8]) -> Vec<f32> {
    let (chunks, _) = bytes.as_chunks::<4>();
    let mut out = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let sample = f32::from_le_bytes(*chunk);
        out.push(if sample.is_finite() { sample } else { 0.0 });
    }
    out
}

/// Builds the exact subprocess program and argument vector for streaming raw `float32le` PCM.
pub fn build_capture_command_args(
    tool: AudioCaptureTool,
    native_id: &str,
    direction: AudioDirection,
    sample_rate_hz: u32,
    channels: u8,
) -> (&'static str, Vec<String>) {
    match tool {
        AudioCaptureTool::Parec => {
            let target = resolve_capture_target_name(native_id, direction);
            (
                "parec",
                vec![
                    "--format=float32le".into(),
                    format!("--rate={sample_rate_hz}"),
                    format!("--channels={channels}"),
                    "--latency-msec=20".into(),
                    format!("--device={target}"),
                ],
            )
        }
        AudioCaptureTool::PwRecord => {
            let mut args = vec![
                "--format=f32".into(),
                format!("--rate={sample_rate_hz}"),
                format!("--channels={channels}"),
                "--raw".into(),
            ];
            if direction == AudioDirection::Playback {
                args.push("-P".into());
                args.push("stream.capture.sink=true".into());
            }
            let pw_target = native_id
                .trim()
                .strip_suffix(".monitor")
                .unwrap_or(native_id.trim());
            if !pw_target.is_empty() {
                args.push(format!("--target={pw_target}"));
            }
            args.push("-".into());
            ("pw-record", args)
        }
    }
}

fn audio_capture_namespace(device_key: Option<&str>, direction: AudioDirection) -> String {
    match (device_key, direction) {
        (Some(id), AudioDirection::Playback) => {
            format!("system.audio.devices.playback/{id}.spectrum")
        }
        (Some(id), AudioDirection::Recording) => {
            format!("system.audio.devices.recording/{id}.spectrum")
        }
        (None, AudioDirection::Recording) => "system.audio.devices.recording".into(),
        (None, AudioDirection::Playback) => "system.audio.spectrum".into(),
    }
}

fn detect_audio_capture_tool(backend: AudioBackend) -> Option<AudioCaptureTool> {
    match backend {
        AudioBackend::WirePlumber => {
            if command_in_path("pw-record") {
                Some(AudioCaptureTool::PwRecord)
            } else if command_in_path("parec") {
                Some(AudioCaptureTool::Parec)
            } else {
                None
            }
        }
        AudioBackend::PulsePactl => {
            if command_in_path("parec") {
                Some(AudioCaptureTool::Parec)
            } else if command_in_path("pw-record") {
                Some(AudioCaptureTool::PwRecord)
            } else {
                None
            }
        }
        AudioBackend::None => None,
    }
}

fn terminate_and_reap_child(shared_child: &Mutex<Option<Child>>) {
    let child_opt = shared_child
        .lock()
        .ok()
        .and_then(|mut guard| guard.take());
    if let Some(mut child) = child_opt {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Starts a demand-activated PipeWire / PulseAudio PCM capture tap streaming `float32le` chunks
/// into `tx` until `stop` becomes `true` or all broadcast subscribers drop.
pub fn start_audio_capture(
    cache: &Mutex<Option<CachedProbe>>,
    host: &str,
    device_key: Option<&str>,
    direction: AudioDirection,
    tx: broadcast::Sender<Arc<RawAudioChunk>>,
    stop: Arc<AtomicBool>,
) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
    let ns = audio_capture_namespace(device_key, direction);
    let probe = resolve_probe(cache);
    if probe.audio == AudioBackend::None {
        return Err(capability_unavailable(
            &probe,
            host,
            &ns,
            "no reachable PipeWire or PulseAudio server with active endpoints on this host",
        ));
    }

    let devices = read_audio_devices_for_backend(&probe, host, &ns)?;
    if devices.is_empty() {
        return Err(capability_unavailable(
            &probe,
            host,
            &ns,
            "no active PipeWire or PulseAudio audio endpoints found on this host",
        ));
    }

    let domain = match direction {
        AudioDirection::Playback => "system.audio.devices.playback",
        AudioDirection::Recording => "system.audio.devices.recording",
    };
    let dev = if let Some(key) = device_key.map(str::trim).filter(|s| !s.is_empty()) {
        find_audio_device(&devices, Some(direction), key).ok_or_else(|| S2Error::NotFound {
            domain: domain.to_owned(),
            id: key.to_owned(),
        })?
    } else {
        default_device(&devices, direction).ok_or_else(|| S2Error::NotFound {
            domain: domain.to_owned(),
            id: direction.as_str().to_owned(),
        })?
    };

    let tool = detect_audio_capture_tool(probe.audio).ok_or_else(|| {
        capability_unavailable(
            &probe,
            host,
            &ns,
            "neither `parec` nor `pw-record` was found on PATH; install `pulseaudio-utils` (or `pipewire-pulse`) or `pipewire-utils` to enable real-time audio spectrum capture",
        )
    })?;

    let native_channels = dev.channels.clamp(1, 32);
    let sample_rate_hz = if dev.sample_rate_hz >= 8_000 {
        dev.sample_rate_hz
    } else {
        48_000
    };
    let device_id = dev.id.clone();

    let (program, args) = build_capture_command_args(
        tool,
        &dev.native_id,
        direction,
        sample_rate_hz,
        native_channels,
    );

    let mut cmd = Command::new(program);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (key, val) in crate::desktop::display_child_env() {
        cmd.env(key, val);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| S2Error::Adapter(format!("failed to spawn `{program}`: {e}")))?;

    let mut stdout = match child.stdout.take() {
        Some(pipe) => pipe,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(S2Error::Adapter(format!(
                "`{program}` spawned without a readable stdout pipe"
            )));
        }
    };

    let shared_child = Arc::new(Mutex::new(Some(child)));
    let reader_done = Arc::new(AtomicBool::new(false));

    // Watchdog thread polls `stop` every 25ms and kills the capture child promptly even if
    // `stdout.read()` is blocked during complete audio silence.
    let wd_stop = Arc::clone(&stop);
    let wd_done = Arc::clone(&reader_done);
    let wd_child = Arc::clone(&shared_child);
    let watchdog = thread::Builder::new()
        .name("s2-linux-audio-wd".into())
        .spawn(move || {
            while !wd_done.load(Ordering::Acquire) {
                if wd_stop.load(Ordering::Acquire) {
                    if let Ok(mut guard) = wd_child.lock()
                        && let Some(ref mut proc_child) = *guard
                    {
                        let _ = proc_child.kill();
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        })
        .ok();

    let info = AudioCaptureInfo {
        device_id: device_id.clone(),
        sample_rate_hz,
        native_channels,
    };

    let chunk_bytes = FFT_SIZE * usize::from(native_channels) * 4;
    let tap_stop = Arc::clone(&stop);
    let tap_done = Arc::clone(&reader_done);
    let tap_child = Arc::clone(&shared_child);
    let tap_device_id = device_id;

    let spawn_res = thread::Builder::new()
        .name("s2-linux-audio-tap".into())
        .spawn(move || {
            let mut buf = vec![0_u8; chunk_bytes];
            let mut filled = 0_usize;

            while !tap_stop.load(Ordering::Acquire) {
                match stdout.read(&mut buf[filled..]) {
                    Ok(0) => break,
                    Ok(n) => {
                        filled += n;
                        if tap_stop.load(Ordering::Acquire) {
                            break;
                        }
                        if filled == chunk_bytes {
                            let samples = decode_f32le_pcm_bytes(&buf);
                            filled = 0;
                            let chunk = Arc::new(RawAudioChunk {
                                device_id: tap_device_id.clone(),
                                sample_rate_hz,
                                native_channels,
                                samples,
                            });
                            if tx.send(chunk).is_err() {
                                tap_stop.store(true, Ordering::Release);
                                break;
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }

            // Close pipe read end first, stop watchdog, and guarantee child is killed + reaped.
            drop(stdout);
            tap_stop.store(true, Ordering::Release);
            tap_done.store(true, Ordering::Release);
            terminate_and_reap_child(&tap_child);
            if let Some(wd) = watchdog {
                let _ = wd.join();
            }
        });

    match spawn_res {
        Ok(handle) => Ok((info, handle)),
        Err(e) => {
            stop.store(true, Ordering::Release);
            reader_done.store(true, Ordering::Release);
            terminate_and_reap_child(&shared_child);
            Err(S2Error::Adapter(format!(
                "failed to spawn Linux audio tap reader thread: {e}"
            )))
        }
    }
}

// ============================================================================
// SUBSYSTEM 3: SYSTEM.APPEARANCE.* (GRADED CAPABILITY LATTICE)
// ============================================================================

fn parse_colorfgbg_env(raw: Option<&str>) -> (String, String) {
    // Typical `COLORFGBG="15;0"` (white fg on black bg) or `"0;15"` (black fg on white bg).
    if let Some(val) = raw {
        let parts: Vec<&str> = val.split(';').collect();
        if let (Some(fg_s), Some(bg_s)) = (parts.first(), parts.last())
            && let (Ok(fg), Ok(bg)) = (fg_s.trim().parse::<u8>(), bg_s.trim().parse::<u8>())
        {
            return (ansi_index_to_hex(fg), ansi_index_to_hex(bg));
        }
    }
    ("#ffffff".to_owned(), "#000000".to_owned())
}

fn ansi_index_to_hex(idx: u8) -> String {
    match idx {
        0 => "#000000",
        1 => "#800000",
        2 => "#008000",
        3 => "#808000",
        4 => "#000080",
        5 => "#800080",
        6 => "#008080",
        7 => "#c0c0c0",
        8 => "#808080",
        9 => "#ff0000",
        10 => "#00ff00",
        11 => "#ffff00",
        12 => "#0000ff",
        13 => "#ff00ff",
        14 => "#00ffff",
        _ => "#ffffff",
    }
    .to_owned()
}

fn get_appearance_namespace(
    probe: &LinuxNamespaceProbe,
    tty_state: &Mutex<TtyAppearanceState>,
    host: &str,
    path: &NamespacePath,
) -> Result<NamespaceReadReport, S2Error> {
    let backend = probe.appearance.label().to_owned();
    let state = tty_state
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();

    if !probe.appearance.is_desktop() {
        // Headless / TTY graded capability lattice: ONLY background.color and foreground.color.
        return match path.canonical.as_str() {
            "system.appearance" => {
                let mut entries = BTreeMap::new();
                entries.insert("background.color".into(), json!(state.background_color));
                entries.insert("foreground.color".into(), json!(state.foreground_color));
                Ok(NamespaceReadReport {
                    namespace: "system.appearance".into(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Control,
                    backend,
                    value: NamespaceValue::Subtree { entries },
                })
            }
            "system.appearance.background.color" => Ok(NamespaceReadReport {
                namespace: "system.appearance.background.color".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Color {
                    value: state.background_color,
                },
            }),
            "system.appearance.foreground.color" => Ok(NamespaceReadReport {
                namespace: "system.appearance.foreground.color".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Color {
                    value: state.foreground_color,
                },
            }),
            "system.appearance.theme" | "system.appearance.background.image" => {
                Err(capability_unavailable(
                    probe,
                    host,
                    &path.canonical,
                    "headless TTY session has no graphical desktop compositor (no DISPLAY/WAYLAND_DISPLAY)",
                ))
            }
            other => Err(capability_unavailable(
                probe,
                host,
                other,
                format!("appearance property `{other}` is not available in headless TTY mode"),
            )),
        };
    }

    let desktop = crate::desktop::resolve_desktop(probe);
    match path.canonical.as_str() {
        "system.appearance" => {
            let theme = desktop.read_theme(&state.theme);
            let (img, fit) =
                desktop.read_wallpaper(&state.background_image, &state.background_fit);
            let bg = desktop.read_color(true, &state.background_color);
            let fg = desktop.read_color(false, &state.foreground_color);
            let mut entries = BTreeMap::new();
            entries.insert("theme".into(), json!(theme));
            entries.insert("background.image".into(), json!({"value": img, "fit": fit}));
            entries.insert("background.color".into(), json!(bg));
            entries.insert("foreground.color".into(), json!(fg));
            Ok(NamespaceReadReport {
                namespace: "system.appearance".into(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Subtree { entries },
            })
        }
        "system.appearance.theme" => Ok(NamespaceReadReport {
            namespace: "system.appearance.theme".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::String {
                value: desktop.read_theme(&state.theme),
            },
        }),
        "system.appearance.background.image" => {
            let (img, fit) =
                desktop.read_wallpaper(&state.background_image, &state.background_fit);
            Ok(NamespaceReadReport {
                namespace: "system.appearance.background.image".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Path {
                    value: img,
                    fit: Some(fit),
                },
            })
        }
        "system.appearance.background.color" => Ok(NamespaceReadReport {
            namespace: "system.appearance.background.color".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::Color {
                value: desktop.read_color(true, &state.background_color),
            },
        }),
        "system.appearance.foreground.color" => Ok(NamespaceReadReport {
            namespace: "system.appearance.foreground.color".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::Color {
                value: desktop.read_color(false, &state.foreground_color),
            },
        }),
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("appearance capability `{other}` is not registered on this host"),
        )),
    }
}

fn set_appearance_namespace(
    probe: &LinuxNamespaceProbe,
    tty_state: &Mutex<TtyAppearanceState>,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let backend = probe.appearance.label().to_owned();
    let outcome = if dry_run {
        "planned_dry_run"
    } else {
        "applied"
    };

    if !probe.appearance.is_desktop()
        && matches!(
            path.canonical.as_str(),
            "system.appearance.theme" | "system.appearance.background.image"
        )
    {
        return Err(capability_unavailable(
            probe,
            host,
            &path.canonical,
            "headless TTY session has no graphical desktop compositor (no DISPLAY/WAYLAND_DISPLAY)",
        ));
    }

    let desktop = crate::desktop::resolve_desktop(probe);
    match path.canonical.as_str() {
        "system.appearance.theme" => {
            let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing theme value for `system.appearance.theme`".into(),
                hint: "Valid values: `dark` | `light`.".into(),
            })?;
            let theme = raw_val.trim().to_ascii_lowercase();
            if !matches!(theme.as_str(), "dark" | "light") {
                return Err(S2Error::Query {
                    domain: "system.appearance.theme".into(),
                    message: format!("invalid theme `{raw_val}`"),
                    hint: "Valid values for `system.appearance.theme`: dark | light".into(),
                });
            }
            let prev = tty_state
                .lock()
                .map(|g| desktop.read_theme(&g.theme))
                .unwrap_or_else(|_| "dark".into());

            let started = Instant::now();
            let native_action = desktop.set_theme(&theme, dry_run)?;
            if !dry_run && let Ok(mut g) = tty_state.lock() {
                g.theme = theme.clone();
            }

            Ok(NamespaceReceipt {
                namespace: "system.appearance.theme".into(),
                verb: "set".into(),
                dry_run,
                outcome: outcome.into(),
                backend,
                elevation_required: false,
                elapsed_ms: if dry_run {
                    0
                } else {
                    started.elapsed().as_millis() as u64
                },
                previous: Some(json!(prev)),
                current: Some(json!(theme)),
                message: format!(
                    "{} desktop theme -> `{theme}`",
                    if dry_run { "Dry-run plan: would set" } else { "Set" }
                ),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.appearance.theme".into()),
            })
        }
        "system.appearance.background.image" => {
            let img_path = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing image path for `system.appearance.background.image`".into(),
                hint: "Example: `s2 set appearance.background.image wallpaper.jpg cover`".into(),
            })?;
            let fit = args
                .get(1)
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_else(|| "cover".to_owned());
            if !matches!(
                fit.as_str(),
                "cover" | "contain" | "fill" | "tile" | "center" | "span"
            ) {
                return Err(S2Error::Query {
                    domain: "system.appearance.background.image".into(),
                    message: format!("invalid wallpaper fit mode `{fit}`"),
                    hint: "Valid fit values: cover | contain | fill | tile | center | span".into(),
                });
            }

            let (prev_img, prev_fit) = tty_state
                .lock()
                .map(|g| desktop.read_wallpaper(&g.background_image, &g.background_fit))
                .unwrap_or_else(|_| (String::new(), "cover".into()));

            let started = Instant::now();
            let native_action = desktop.set_wallpaper(img_path, &fit, dry_run)?;
            if !dry_run && let Ok(mut g) = tty_state.lock() {
                g.background_image = img_path.clone();
                g.background_fit = fit.clone();
            }

            Ok(NamespaceReceipt {
                namespace: "system.appearance.background.image".into(),
                verb: "set".into(),
                dry_run,
                outcome: outcome.into(),
                backend,
                elevation_required: false,
                elapsed_ms: if dry_run {
                    0
                } else {
                    started.elapsed().as_millis() as u64
                },
                previous: Some(json!({"value": prev_img, "fit": prev_fit})),
                current: Some(json!({"value": img_path, "fit": fit})),
                message: format!(
                    "{} wallpaper image -> `{img_path}` (fit={fit})",
                    if dry_run { "Dry-run plan: would set" } else { "Set" }
                ),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.appearance.background.image".into()),
            })
        }
        "system.appearance.background.color" | "system.appearance.foreground.color" => {
            let is_bg = path.canonical == "system.appearance.background.color";
            let role = if is_bg { "background" } else { "foreground" };
            let raw_color = args.first().ok_or_else(|| S2Error::Parse {
                message: format!("missing color value for `{}`", path.canonical),
                hint: format!("Example: `s2 set appearance.{role}.color 1e1e2e`"),
            })?;
            let hex = normalize_color_token(raw_color).map_err(|msg| S2Error::Query {
                domain: path.canonical.clone(),
                message: msg,
                hint: "Pass 6-digit hex (`ffffff`), 3-digit hex (`fff`), or CSS color name (`slate`, `white`).".into(),
            })?;

            let prev = tty_state
                .lock()
                .map(|g| {
                    let fb = if is_bg {
                        &g.background_color
                    } else {
                        &g.foreground_color
                    };
                    desktop.read_color(is_bg, fb)
                })
                .unwrap_or_else(|_| {
                    if is_bg {
                        "#000000".into()
                    } else {
                        "#ffffff".into()
                    }
                });

            let started = Instant::now();
            let native_action = desktop.set_color(is_bg, &hex, dry_run)?;
            if !dry_run && let Ok(mut g) = tty_state.lock() {
                if is_bg {
                    g.background_color = hex.clone();
                } else {
                    g.foreground_color = hex.clone();
                }
            }

            Ok(NamespaceReceipt {
                namespace: path.canonical.clone(),
                verb: "set".into(),
                dry_run,
                outcome: outcome.into(),
                backend,
                elevation_required: false,
                elapsed_ms: if dry_run {
                    0
                } else {
                    started.elapsed().as_millis() as u64
                },
                previous: Some(json!(prev)),
                current: Some(json!(hex)),
                message: format!(
                    "{} {} {role} color -> `{hex}`",
                    if dry_run { "Dry-run plan: would set" } else { "Set" },
                    if probe.appearance.is_desktop() {
                        "desktop"
                    } else {
                        "TTY"
                    }
                ),
                native_action: Some(native_action),
                inspect_cmd: Some(format!("s2 get {}", path.canonical)),
            })
        }
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("appearance capability `{other}` is not writable on this host"),
        )),
    }
}

// ============================================================================
// SUBSYSTEM 4: SYSTEM.CLIPBOARD.* (MIME-AGNOSTIC, SENSITIVITY: SECRET)
// ============================================================================

/// Classifies a MIME media type into S² clipboard kind (`text` | `image` | `files` | `binary`).
pub fn classify_mime_kind(mime: &str) -> &'static str {
    let low = mime.trim().to_ascii_lowercase();
    let base = low.split(';').next().unwrap_or(&low).trim();
    if matches!(
        base,
        "text/uri-list"
            | "x-special/gnome-copied-files"
            | "x-special/kde-cutselection"
            | "application/x-kde-cutselection"
    ) {
        return "files";
    }
    if base.starts_with("image/") {
        return "image";
    }
    if base.starts_with("text/")
        || matches!(
            base,
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "utf8_string"
                | "string"
                | "text"
        )
    {
        return "text";
    }
    "binary"
}

fn is_text_like_mime(mime: &str) -> bool {
    matches!(classify_mime_kind(mime), "text" | "files")
}

/// Parses `wl-paste --list-types` output into deduplicated [`ClipboardMimeEntry`] rows.
pub fn parse_wl_paste_mime_list(output: &str) -> Vec<ClipboardMimeEntry> {
    let mut seen = BTreeSet::new();
    let mut entries = Vec::new();
    for line in output.lines() {
        let mime = line.trim();
        if mime.is_empty() {
            continue;
        }
        let key = mime.to_ascii_lowercase();
        if seen.insert(key) {
            entries.push(ClipboardMimeEntry {
                mime: mime.to_owned(),
                kind: classify_mime_kind(mime).to_owned(),
                bytes: 0,
            });
        }
    }
    entries
}

/// Parses `xclip -selection clipboard -o -t TARGETS` output, filtering X11 control atoms
/// and normalizing legacy text atoms (`UTF8_STRING`, `STRING`, `TEXT`).
pub fn parse_xclip_targets(output: &str) -> Vec<ClipboardMimeEntry> {
    let mut seen = BTreeSet::new();
    let mut entries = Vec::new();
    for line in output.lines() {
        let token = line.trim();
        if token.is_empty() {
            continue;
        }
        let upper = token.to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "TARGETS"
                | "MULTIPLE"
                | "TIMESTAMP"
                | "SAVE_TARGETS"
                | "DELETE"
                | "INSERT_PROPERTY"
                | "INSERT_SELECTION"
                | "ATOM_PAIR"
                | "COMPOUND_TEXT"
                | "SAVE_TARGETS_ATOM"
        ) {
            continue;
        }

        let normalized = match upper.as_str() {
            "UTF8_STRING" | "STRING" | "TEXT" => "text/plain;charset=utf-8",
            _ if token.contains('/') => token,
            _ => continue,
        };

        let key = normalized.to_ascii_lowercase();
        if seen.insert(key) {
            entries.push(ClipboardMimeEntry {
                mime: normalized.to_owned(),
                kind: classify_mime_kind(normalized).to_owned(),
                bytes: 0,
            });
        }
    }
    entries
}

/// Selects the target MIME type to fetch given available formats and an optional caller hint.
pub fn choose_preferred_mime(available: &[ClipboardMimeEntry], hint: Option<&str>) -> String {
    if let Some(raw_hint) = hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let hint_low = raw_hint.to_ascii_lowercase();
        if let Some(exact) = available
            .iter()
            .find(|e| e.mime.eq_ignore_ascii_case(raw_hint))
        {
            return exact.mime.clone();
        }
        if let Some(prefix) = available.iter().find(|e| {
            e.mime
                .split(';')
                .next()
                .is_some_and(|b| b.trim().eq_ignore_ascii_case(&hint_low))
        }) {
            return prefix.mime.clone();
        }
        return raw_hint.to_owned();
    }

    for preferred in ["text/plain;charset=utf-8", "text/plain"] {
        if let Some(found) = available
            .iter()
            .find(|e| e.mime.eq_ignore_ascii_case(preferred))
        {
            return found.mime.clone();
        }
    }
    if let Some(text) = available.iter().find(|e| e.kind == "text") {
        return text.mime.clone();
    }
    if let Some(img) = available
        .iter()
        .find(|e| e.mime.eq_ignore_ascii_case("image/png"))
    {
        return img.mime.clone();
    }
    if let Some(first) = available.first() {
        return first.mime.clone();
    }
    "text/plain;charset=utf-8".to_owned()
}

fn read_clipboard_mimes_with_probe(
    probe: &LinuxNamespaceProbe,
    host: &str,
) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
    match probe.clipboard {
        ClipboardBackend::None => Err(capability_unavailable(
            probe,
            host,
            "system.clipboard.mime",
            "no graphical clipboard session (`wl-paste`/`wl-copy` on Wayland or `xclip`/`xsel` on X11) is available on this host",
        )),
        ClipboardBackend::WaylandWlClip => {
            let out = run_cmd_capture("wl-paste", &["--list-types"], PROBE_TIMEOUT)
                .map_err(S2Error::Adapter)?;
            if !out.success {
                let stderr = String::from_utf8_lossy(&out.stderr).to_ascii_lowercase();
                if stderr.contains("nothing is copied") || stderr.contains("no selection") {
                    return Ok(Vec::new());
                }
                return Err(S2Error::Adapter(format!(
                    "wl-paste --list-types failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            Ok(parse_wl_paste_mime_list(&String::from_utf8_lossy(
                &out.stdout,
            )))
        }
        ClipboardBackend::X11Xclip => {
            let out = run_cmd_capture(
                "xclip",
                &["-selection", "clipboard", "-o", "-t", "TARGETS"],
                PROBE_TIMEOUT,
            )
            .map_err(S2Error::Adapter)?;
            if !out.success {
                return Ok(Vec::new());
            }
            Ok(parse_xclip_targets(&String::from_utf8_lossy(&out.stdout)))
        }
        ClipboardBackend::X11Xsel => {
            let out = run_cmd_capture("xsel", &["--clipboard", "--output"], PROBE_TIMEOUT)
                .map_err(S2Error::Adapter)?;
            if !out.success || out.stdout.is_empty() {
                return Ok(Vec::new());
            }
            Ok(vec![ClipboardMimeEntry {
                mime: "text/plain;charset=utf-8".into(),
                kind: "text".into(),
                bytes: out.stdout.len() as u64,
            }])
        }
    }
}

fn build_clipboard_blob(mime: String, raw_bytes: Vec<u8>) -> NamespaceValue {
    let bytes = raw_bytes.len() as u64;
    let text = if is_text_like_mime(&mime) {
        std::str::from_utf8(&raw_bytes).ok().map(ToOwned::to_owned)
    } else {
        None
    };
    let preview = match &text {
        Some(t) => t.chars().take(120).collect(),
        None => format!("<{mime}, {bytes} bytes>"),
    };
    NamespaceValue::Blob {
        mime,
        bytes,
        text,
        preview,
        raw_bytes,
    }
}

fn get_clipboard_namespace(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
    mime_hint: Option<&str>,
) -> Result<NamespaceReadReport, S2Error> {
    if probe.clipboard == ClipboardBackend::None {
        return Err(capability_unavailable(
            probe,
            host,
            &path.canonical,
            "no graphical clipboard session (`wl-paste`/`wl-copy` on Wayland or `xclip`/`xsel` on X11) is available on this host",
        ));
    }

    let backend = probe.clipboard.label().to_owned();
    match path.canonical.as_str() {
        "system.clipboard.mime" => Ok(NamespaceReadReport {
            namespace: "system.clipboard.mime".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            backend,
            value: NamespaceValue::MimeList {
                entries: read_clipboard_mimes_with_probe(probe, host)?,
            },
        }),
        "system.clipboard" => {
            let available = read_clipboard_mimes_with_probe(probe, host).unwrap_or_default();
            if available.is_empty() && mime_hint.is_none() {
                return Ok(NamespaceReadReport {
                    namespace: "system.clipboard".into(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Rw,
                    sensitivity: NamespaceSensitivity::Secret,
                    backend,
                    value: NamespaceValue::Null,
                });
            }

            let target_mime = choose_preferred_mime(&available, mime_hint);
            let out = match probe.clipboard {
                ClipboardBackend::WaylandWlClip => run_cmd_capture(
                    "wl-paste",
                    &["--type", &target_mime, "--no-newline"],
                    CMD_TIMEOUT,
                )
                .map_err(S2Error::Adapter)?,
                ClipboardBackend::X11Xclip => run_cmd_capture(
                    "xclip",
                    &["-selection", "clipboard", "-o", "-t", &target_mime],
                    CMD_TIMEOUT,
                )
                .map_err(S2Error::Adapter)?,
                ClipboardBackend::X11Xsel => {
                    run_cmd_capture("xsel", &["--clipboard", "--output"], CMD_TIMEOUT)
                        .map_err(S2Error::Adapter)?
                }
                ClipboardBackend::None => unreachable!(),
            };

            if !out.success {
                if let Some(hint) = mime_hint {
                    return Err(S2Error::NotFound {
                        domain: "system.clipboard.mime".into(),
                        id: hint.to_owned(),
                    });
                }
                return Ok(NamespaceReadReport {
                    namespace: "system.clipboard".into(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Rw,
                    sensitivity: NamespaceSensitivity::Secret,
                    backend,
                    value: NamespaceValue::Null,
                });
            }

            Ok(NamespaceReadReport {
                namespace: "system.clipboard".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Secret,
                backend,
                value: build_clipboard_blob(target_mime, out.stdout),
            })
        }
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("clipboard capability `{other}` is not registered on this host"),
        )),
    }
}

/// Builds the read-only `system.display.virtual` status report from a passive
/// [`crate::desktop::VirtualDisplayProbe`] and `<sys_root>` DRM snapshot (0% idle load).
pub fn get_virtual_display_namespace_from(
    vd_probe: &crate::desktop::VirtualDisplayProbe,
    sys_root: &std::path::Path,
) -> NamespaceReadReport {
    let drm = crate::desktop::probe_drm_display_power(sys_root);
    let note = if let Some(sleep_hint) = drm.sleep_hint() {
        if vd_probe.available {
            format!(
                "Demand-activated virtual display runtime detected (0% idle load; inactive until started). {sleep_hint}"
            )
        } else {
            format!(
                "{}. {sleep_hint}",
                vd_probe
                    .reason
                    .as_deref()
                    .unwrap_or("No headless virtual display runtime installed")
            )
        }
    } else if vd_probe.available {
        "Demand-activated headless virtual display runtime detected (0% idle load; inactive until started).".to_owned()
    } else {
        vd_probe
            .reason
            .clone()
            .unwrap_or_else(|| {
                "No headless virtual display runtime installed; inspect `s2 setup --check` (`media-virtual-display`).".to_owned()
            })
    };

    let mut entries = BTreeMap::new();
    entries.insert("active".into(), json!(false));
    entries.insert("demand_activated".into(), json!(true));
    entries.insert("available".into(), json!(vd_probe.available));
    entries.insert("backend".into(), json!(vd_probe.backend));
    entries.insert("detected_runtimes".into(), json!(vd_probe.detected_runtimes));
    entries.insert(
        "drm_connected_outputs".into(),
        json!(drm.connected_outputs),
    );
    entries.insert("drm_dpms_sleeping".into(), json!(drm.dpms_sleeping));
    entries.insert("note".into(), json!(note));

    NamespaceReadReport {
        namespace: "system.display.virtual".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Secret,
        backend: vd_probe.backend.clone(),
        value: NamespaceValue::Subtree { entries },
    }
}

fn get_console_namespace_from(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
    mime_hint: Option<&str>,
    dev_root: &std::path::Path,
    sys_root: &std::path::Path,
) -> Result<NamespaceReadReport, S2Error> {
    if (path.canonical == "system.console" && path.item_key.is_none())
        || (path.collection.as_deref() == Some("system.console")
            && path.item_key.is_some()
            && path.member.is_none())
    {
        let screen =
            crate::console::read_console_screen_from(dev_root, sys_root, path.item_key.as_deref())
                .map_err(|e| crate::console::attach_host(e, host))?;
        return Ok(crate::console::console_screen_to_read_report(
            path, screen, mime_hint,
        ));
    }

    if path.canonical == "system.console.vts" && path.item_key.is_none() {
        let vts = crate::console::list_console_vts_from(dev_root, sys_root)
            .map_err(|e| crate::console::attach_host(e, host))?;
        let active_id = vts
            .iter()
            .find(|v| v.active)
            .map(|v| v.id.clone())
            .unwrap_or_default();
        let mut entries = BTreeMap::new();
        entries.insert("count".into(), json!(vts.len()));
        entries.insert("active".into(), json!(active_id));
        entries.insert("vts".into(), json!(vts));
        return Ok(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend: crate::console::CONSOLE_BACKEND.to_owned(),
            value: NamespaceValue::Subtree { entries },
        });
    }

    if path.collection.as_deref() == Some("system.console.vts")
        && let Some(key) = path.item_key.as_deref()
        && path.member.is_none()
    {
        let vts = crate::console::list_console_vts_from(dev_root, sys_root)
            .map_err(|e| crate::console::attach_host(e, host))?;
        let target_idx = crate::console::parse_vt_key(key);
        let Some(vt) = vts.into_iter().find(|v| {
            v.id.eq_ignore_ascii_case(key) || target_idx.is_some_and(|idx| v.index == idx)
        }) else {
            return Err(S2Error::NotFound {
                domain: "console".to_owned(),
                id: key.to_owned(),
            });
        };
        let mut entries = BTreeMap::new();
        entries.insert("id".into(), json!(vt.id));
        entries.insert("index".into(), json!(vt.index));
        entries.insert("active".into(), json!(vt.active));
        entries.insert("cols".into(), json!(vt.cols));
        entries.insert("rows".into(), json!(vt.rows));
        entries.insert("cursor_x".into(), json!(vt.cursor_x));
        entries.insert("cursor_y".into(), json!(vt.cursor_y));
        entries.insert("unicode".into(), json!(vt.unicode));
        entries.insert("readable".into(), json!(vt.readable));
        entries.insert("device_path".into(), json!(vt.device_path));
        return Ok(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend: crate::console::CONSOLE_BACKEND.to_owned(),
            value: NamespaceValue::Subtree { entries },
        });
    }

    Err(capability_unavailable(
        probe,
        host,
        &path.canonical,
        format!(
            "console capability `{}` is not registered on this host",
            path.canonical
        ),
    ))
}

fn set_clipboard_namespace(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    blob: Option<(&str, &[u8])>,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if probe.clipboard == ClipboardBackend::None {
        return Err(capability_unavailable(
            probe,
            host,
            &path.canonical,
            "no graphical clipboard session (`wl-paste`/`wl-copy` on Wayland or `xclip`/`xsel` on X11) is available on this host",
        ));
    }

    if path.canonical == "system.clipboard.mime" {
        return Err(S2Error::Query {
            domain: path.canonical.clone(),
            message: "capability `system.clipboard.mime` is read-only (`access=ro`)".into(),
            hint: "Read it with `s2 clipboard.mime`.".into(),
        });
    }
    if path.canonical != "system.clipboard" {
        return Err(capability_unavailable(
            probe,
            host,
            &path.canonical,
            format!("clipboard capability `{}` is not writable", path.canonical),
        ));
    }

    let owned_inline: Vec<u8>;
    let (mime, data): (String, &[u8]) = if let Some((m, bytes)) = blob {
        (m.to_owned(), bytes)
    } else {
        let payload = args.first().ok_or_else(|| S2Error::Parse {
            message: "missing value or blob payload for `system.clipboard`".into(),
            hint: "Example: `s2 set clipboard \"hello\" [text/plain]`".into(),
        })?;
        let m = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "text/plain;charset=utf-8".into());
        owned_inline = payload.as_bytes().to_vec();
        (m, &owned_inline)
    };

    let byte_len = data.len() as u64;
    let preview = if is_text_like_mime(&mime) {
        std::str::from_utf8(data)
            .map(|s| s.chars().take(64).collect::<String>())
            .unwrap_or_else(|_| format!("<{mime}, {byte_len} bytes>"))
    } else {
        format!("<{mime}, {byte_len} bytes>")
    };

    let native_action = match probe.clipboard {
        ClipboardBackend::WaylandWlClip => format!("wl-copy --type {mime}"),
        ClipboardBackend::X11Xclip => format!("xclip -selection clipboard -i -t {mime}"),
        ClipboardBackend::X11Xsel => "xsel --clipboard --input".into(),
        ClipboardBackend::None => unreachable!(),
    };
    let backend = probe.clipboard.label().to_owned();

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.clipboard".into(),
            verb: "set".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required: false,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({
                "mime": mime,
                "bytes": byte_len,
                "preview": preview,
            })),
            message: format!(
                "Dry-run plan: would write clipboard payload ({mime}, {byte_len} bytes)"
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 clipboard.mime".into()),
        });
    }

    let started = Instant::now();
    let ok = match probe.clipboard {
        ClipboardBackend::WaylandWlClip => {
            run_cmd_with_stdin_detached_io("wl-copy", &["--type", &mime], data, CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?
        }
        ClipboardBackend::X11Xclip => run_cmd_with_stdin_detached_io(
            "xclip",
            &["-selection", "clipboard", "-i", "-t", &mime],
            data,
            CMD_TIMEOUT,
        )
        .map_err(S2Error::Adapter)?,
        ClipboardBackend::X11Xsel => {
            run_cmd_with_stdin_detached_io("xsel", &["--clipboard", "--input"], data, CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?
        }
        ClipboardBackend::None => unreachable!(),
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    if !ok {
        return Err(S2Error::Adapter(format!("`{native_action}` returned non-zero status")));
    }

    Ok(NamespaceReceipt {
        namespace: "system.clipboard".into(),
        verb: "set".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend,
        elevation_required: false,
        elapsed_ms,
        previous: None,
        current: Some(json!({
            "mime": mime,
            "bytes": byte_len,
            "preview": preview,
        })),
        message: format!("Wrote clipboard payload ({mime}, {byte_len} bytes)"),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 clipboard.mime".into()),
    })
}

fn run_clipboard_clear(
    probe: &LinuxNamespaceProbe,
    host: &str,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if probe.clipboard == ClipboardBackend::None {
        return Err(capability_unavailable(
            probe,
            host,
            "system.clipboard.clear",
            "no graphical clipboard session (`wl-paste`/`wl-copy` on Wayland or `xclip`/`xsel` on X11) is available on this host",
        ));
    }

    let backend = probe.clipboard.label().to_owned();
    let native_action = match probe.clipboard {
        ClipboardBackend::WaylandWlClip => "wl-copy --clear".to_owned(),
        ClipboardBackend::X11Xclip => "xclip -selection clipboard -i </dev/null".to_owned(),
        ClipboardBackend::X11Xsel => "xsel --clipboard --clear".to_owned(),
        ClipboardBackend::None => unreachable!(),
    };

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.clipboard.clear".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required: false,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({"formats": 0})),
            message: "Dry-run plan: would clear all clipboard formats".into(),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 clipboard.mime".into()),
        });
    }

    let started = Instant::now();
    let ok = match probe.clipboard {
        ClipboardBackend::WaylandWlClip => {
            run_cmd_capture("wl-copy", &["--clear"], CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?
                .success
        }
        ClipboardBackend::X11Xclip => run_cmd_with_stdin_detached_io(
            "xclip",
            &["-selection", "clipboard", "-i"],
            &[],
            CMD_TIMEOUT,
        )
        .map_err(S2Error::Adapter)?,
        ClipboardBackend::X11Xsel => {
            run_cmd_capture("xsel", &["--clipboard", "--clear"], CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?
                .success
        }
        ClipboardBackend::None => unreachable!(),
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    if !ok {
        return Err(S2Error::Adapter(format!(
            "`{native_action}` failed to clear clipboard"
        )));
    }

    Ok(NamespaceReceipt {
        namespace: "system.clipboard.clear".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend,
        elevation_required: false,
        elapsed_ms,
        previous: None,
        current: Some(json!({"formats": 0})),
        message: "Cleared all clipboard formats".into(),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 clipboard.mime".into()),
    })
}

// ============================================================================
// PLATFORM-INDEPENDENT UNIT TESTS (RUN ON WINDOWS & LINUX)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InitSystem, LinuxAdapter};
    use s2_engine::PlatformAdapter;

    const SAMPLE_PACTL_INFO: &str = "\
Server String: /run/user/1000/pulse/native
Server Name: PulseAudio (on PipeWire 1.2.7)
Default Sink: alsa_output.pci-0000_00_1f.3.analog-stereo
Default Source: alsa_input.usb-Shure_MV7-00.mono-fallback
";

    const SAMPLE_PACTL_SINKS: &str = "\
Sink #47
\tState: RUNNING
\tName: alsa_output.pci-0000_00_1f.3.analog-stereo
\tDescription: Built-in Audio Analog Stereo
\tMute: no
\tVolume: front-left: 42598 /  65% / -11.22 dB,   front-right: 42598 /  65% / -11.22 dB
\tBase Volume: 65536 / 100% / 0.00 dB
\tActive Port: analog-output-lineout
\tPorts:
\t\tanalog-output-lineout: Line Out (priority: 9000, available)
\t\tanalog-output-headphones: Headphones (priority: 9900, not available)

Sink #52
\tState: SUSPENDED
\tName: alsa_output.pci-0000_01_00.1.hdmi-stereo
\tDescription: Built-in Audio Analog Stereo
\tMute: yes
\tVolume: front-left: 65536 / 100% / 0.00 dB,   front-right: 65536 / 100% / 0.00 dB
\tActive Port: hdmi-output-0
\tPorts:
\t\thdmi-output-0: HDMI / DisplayPort (priority: 5900, not available)
";

    const SAMPLE_PACTL_SOURCES: &str = "\
Source #48
\tState: IDLE
\tName: alsa_output.pci-0000_00_1f.3.analog-stereo.monitor
\tDescription: Monitor of Built-in Audio Analog Stereo
\tMute: no
\tVolume: front-left: 65536 / 100% / 0.00 dB
\tMonitor of Sink: alsa_output.pci-0000_00_1f.3.analog-stereo

Source #55
\tState: RUNNING
\tName: alsa_input.usb-Shure_MV7-00.mono-fallback
\tDescription: Shure MV7 Mono
\tMute: no
\tVolume: mono: 49152 /  75% / -7.50 dB
\tMonitor of Sink: n/a
";

    #[test]
    fn pactl_parser_handles_slug_dedup_defaults_volume_mute_and_skips_monitors() {
        let defaults = parse_pactl_info(SAMPLE_PACTL_INFO);
        assert_eq!(
            defaults.default_sink,
            "alsa_output.pci-0000_00_1f.3.analog-stereo"
        );
        assert_eq!(
            defaults.default_source,
            "alsa_input.usb-Shure_MV7-00.mono-fallback"
        );

        let devices = parse_pactl_devices(SAMPLE_PACTL_SINKS, SAMPLE_PACTL_SOURCES, &defaults);
        assert_eq!(devices.len(), 3, "monitor source must be skipped");

        let sink1 = &devices[0];
        assert_eq!(sink1.id, "built-in-audio-analog-stereo");
        assert_eq!(sink1.direction, AudioDirection::Playback);
        assert!(sink1.is_default);
        assert!(sink1.connected);
        assert!((sink1.volume - 0.65).abs() < 1e-6);
        assert!(!sink1.muted);

        // Duplicate description gets deterministic `-2` suffix; unavailable active port => connected=false.
        let sink2 = &devices[1];
        assert_eq!(sink2.id, "built-in-audio-analog-stereo-2");
        assert_eq!(sink2.direction, AudioDirection::Playback);
        assert!(!sink2.is_default);
        assert!(!sink2.connected);
        assert!((sink2.volume - 1.0).abs() < 1e-6);
        assert!(sink2.muted);

        let mic = &devices[2];
        assert_eq!(mic.id, "shure-mv7-mono");
        assert_eq!(mic.direction, AudioDirection::Recording);
        assert!(mic.is_default);
        assert!(mic.connected);
        assert!((mic.volume - 0.75).abs() < 1e-6);
        assert!(!mic.muted);

        // Lookup by slug id, native_id, or human name.
        assert_eq!(
            find_audio_device(&devices, Some(AudioDirection::Playback), "built-in-audio-analog-stereo")
                .unwrap()
                .native_id,
            sink1.native_id
        );
        assert_eq!(
            find_audio_device(
                &devices,
                Some(AudioDirection::Playback),
                "alsa_output.pci-0000_01_00.1.hdmi-stereo"
            )
            .unwrap()
            .id,
            "built-in-audio-analog-stereo-2"
        );
        assert_eq!(
            find_audio_device(&devices, Some(AudioDirection::Recording), "Shure MV7 Mono")
                .unwrap()
                .id,
            "shure-mv7-mono"
        );
    }

    #[test]
    fn wpctl_status_parser_extracts_sinks_and_sources() {
        let sample = "\
PipeWire 'pipewire-0' [1.2.7]
Audio
 ├─ Devices:
 │      44. Built-in Audio
 ├─ Sinks:
 │  *   47. Built-in Audio Analog Stereo        [vol: 0.42]
 │      52. HDMI / DisplayPort                  [vol: 1.00 MUTED]
 ├─ Sources:
 │  *   55. Shure MV7 Mono                      [vol: 0.80]
 │      56. Monitor of Built-in Audio           [vol: 1.00]
Video
 ├─ Devices:
";
        let devs = parse_wpctl_status(sample);
        assert_eq!(devs.len(), 3);
        assert_eq!(devs[0].id, "built-in-audio-analog-stereo");
        assert_eq!(devs[0].native_id, "47");
        assert!(devs[0].is_default);
        assert!((devs[0].volume - 0.42).abs() < 1e-6);
        assert!(!devs[0].muted);

        assert_eq!(devs[1].id, "hdmi-displayport");
        assert!(!devs[1].is_default);
        assert!(devs[1].muted);

        assert_eq!(devs[2].id, "shure-mv7-mono");
        assert_eq!(devs[2].direction, AudioDirection::Recording);
        assert!(devs[2].is_default);
    }

    #[test]
    fn clock_parsers_handle_unix_utc_offset_localtime_timedatectl_and_chronyc() {
        assert_eq!(format_unix_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_utc(1_776_427_200), "2026-04-17T12:00:00Z");
        assert_eq!(
            normalize_iso8601_offset("2026-04-17T08:00:00-0400"),
            "2026-04-17T08:00:00-04:00"
        );
        assert_eq!(
            normalize_iso8601_offset("2026-04-17T17:30:00+0530"),
            "2026-04-17T17:30:00+05:30"
        );
        assert_eq!(
            normalize_iso8601_offset("2026-04-17T12:00:00Z"),
            "2026-04-17T12:00:00Z"
        );

        assert_eq!(
            parse_localtime_symlink("/usr/share/zoneinfo/America/New_York").as_deref(),
            Some("America/New_York")
        );
        assert_eq!(
            parse_localtime_symlink("../usr/share/zoneinfo/posix/Europe/Berlin").as_deref(),
            Some("Europe/Berlin")
        );
        assert_eq!(
            parse_localtime_symlink("/usr/share/zoneinfo/UTC").as_deref(),
            Some("UTC")
        );
        // NixOS symlinks `/etc/localtime -> /etc/zoneinfo/<IANA>` without `/usr/share`.
        assert_eq!(
            parse_localtime_symlink("/etc/zoneinfo/America/New_York").as_deref(),
            Some("America/New_York")
        );

        let show_out = "Timezone=America/New_York\nNTP=yes\nNTPSynchronized=yes\n";
        let ts_out = "ServerName=0.debian.pool.ntp.org\nServerAddress=203.0.113.10\n";
        let ntp = parse_timedatectl_ntp(show_out, ts_out);
        assert!(ntp.synced);
        assert_eq!(ntp.server, "0.debian.pool.ntp.org");

        let chrony_ok = "\
Reference ID    : CB00710A (ntp.ubuntu.com)
Stratum         : 3
Leap status     : Normal
";
        let c_ok = parse_chronyc_tracking(chrony_ok);
        assert!(c_ok.synced);
        assert_eq!(c_ok.server, "ntp.ubuntu.com");

        let chrony_unsynced = "\
Reference ID    : 00000000 ()
Stratum         : 0
Leap status     : Not synchronised
";
        let c_no = parse_chronyc_tracking(chrony_unsynced);
        assert!(!c_no.synced);
        assert!(c_no.server.is_empty());
    }

    #[test]
    fn clipboard_mime_parsers_and_kind_classifier() {
        let wl = "text/plain;charset=utf-8\ntext/html\nimage/png\ntext/uri-list\napplication/octet-stream\ntext/html\n";
        let wl_entries = parse_wl_paste_mime_list(wl);
        assert_eq!(wl_entries.len(), 5);
        assert_eq!(wl_entries[0].kind, "text");
        assert_eq!(wl_entries[1].kind, "text");
        assert_eq!(wl_entries[2].kind, "image");
        assert_eq!(wl_entries[3].kind, "files");
        assert_eq!(wl_entries[4].kind, "binary");

        let xclip = "TIMESTAMP\nTARGETS\nMULTIPLE\nUTF8_STRING\nSTRING\nimage/png\nx-special/gnome-copied-files\n";
        let x_entries = parse_xclip_targets(xclip);
        assert_eq!(x_entries.len(), 3);
        assert_eq!(x_entries[0].mime, "text/plain;charset=utf-8");
        assert_eq!(x_entries[0].kind, "text");
        assert_eq!(x_entries[1].mime, "image/png");
        assert_eq!(x_entries[1].kind, "image");
        assert_eq!(x_entries[2].mime, "x-special/gnome-copied-files");
        assert_eq!(x_entries[2].kind, "files");

        assert_eq!(
            choose_preferred_mime(&wl_entries, None),
            "text/plain;charset=utf-8"
        );
        assert_eq!(
            choose_preferred_mime(&wl_entries, Some("text/plain")),
            "text/plain;charset=utf-8"
        );
        assert_eq!(
            choose_preferred_mime(&wl_entries, Some("image/png")),
            "image/png"
        );
    }

    #[test]
    fn honest_capability_lattice_headless_vs_desktop() {
        // 1. Headless Stone (e.g. stone-topaz-butte): NO GUI, NO audio, NO clipboard.
        let headless_probe = LinuxNamespaceProbe::headless_stone();
        assert!(!headless_probe.graphical);
        assert_eq!(headless_probe.audio, AudioBackend::None);
        assert_eq!(headless_probe.appearance, AppearanceBackend::TtyAnsi);
        assert_eq!(headless_probe.clipboard, ClipboardBackend::None);

        let headless_caps = build_capabilities(&headless_probe);
        let headless_names: Vec<&str> = headless_caps.iter().map(|d| d.namespace.as_str()).collect();

        // Must OMIT audio.*, clipboard.*, appearance.theme, appearance.background.image.
        assert!(!headless_names.iter().any(|n| n.starts_with("system.audio")));
        assert!(!headless_names.iter().any(|n| n.starts_with("system.clipboard")));
        assert!(!headless_names.contains(&"system.appearance.theme"));
        assert!(!headless_names.contains(&"system.appearance.background.image"));

        // Must RETAIN clock.* and TTY appearance color properties.
        assert!(headless_names.contains(&"system.clock"));
        assert!(headless_names.contains(&"system.clock.utc"));
        assert!(headless_names.contains(&"system.clock.local"));
        assert!(headless_names.contains(&"system.clock.timezone"));
        assert!(headless_names.contains(&"system.clock.ntp.synced"));
        assert!(headless_names.contains(&"system.clock.ntp.server"));
        assert!(headless_names.contains(&"system.clock.sync"));
        assert!(headless_names.contains(&"system.appearance"));
        assert!(headless_names.contains(&"system.appearance.background.color"));
        assert!(headless_names.contains(&"system.appearance.foreground.color"));
        let headless_events = headless_caps
            .iter()
            .find(|d| d.namespace == "system.events")
            .expect("headless host must advertise system.events");
        assert_eq!(headless_events.backend, "linux/diff");

        // Calling `set appearance.background.image` on headless Stone returns CapabilityUnavailable
        // with sibling hint `system.appearance.background.color`!
        let headless_adapter =
            LinuxAdapter::with_namespace_probe(InitSystem::Systemd, headless_probe);
        let img_path = NamespacePath::parse("appearance.background.image").unwrap();
        let err = headless_adapter
            .namespace_set(&img_path, &["foo.jpg".into()], None, true)
            .unwrap_err();
        match err {
            S2Error::CapabilityUnavailable {
                namespace,
                siblings,
                ..
            } => {
                assert_eq!(namespace, "system.appearance.background.image");
                assert!(
                    siblings
                        .iter()
                        .any(|s| s == "system.appearance.background.color"),
                    "expected sibling hint system.appearance.background.color, got {siblings:?}"
                );
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        // 2. Full Wayland Desktop (e.g. test-01 CachyOS with PipeWire + GNOME/KDE + wl-clipboard).
        let desktop_probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("KDE".into()),
            has_pactl_devices: true,
            has_kde_config: true,
            has_timedatectl: true,
            has_wl_clipboard: true,
            ..ProbeSignals::default()
        });
        assert!(desktop_probe.graphical);
        assert_eq!(desktop_probe.audio, AudioBackend::PulsePactl);
        assert_eq!(desktop_probe.appearance, AppearanceBackend::KdePlasma);
        assert_eq!(desktop_probe.clipboard, ClipboardBackend::WaylandWlClip);

        let desktop_caps = build_capabilities(&desktop_probe);
        let desktop_names: Vec<&str> = desktop_caps.iter().map(|d| d.namespace.as_str()).collect();
        assert!(desktop_names.contains(&"system.audio.volume"));
        assert!(desktop_names.contains(&"system.audio.devices.playback"));
        assert!(desktop_names.contains(&"system.appearance.theme"));
        assert!(desktop_names.contains(&"system.appearance.background.image"));
        assert!(desktop_names.contains(&"system.appearance.background.color"));
        assert!(desktop_names.contains(&"system.clock.sync"));
        assert!(desktop_names.contains(&"system.clipboard"));
        assert!(desktop_names.contains(&"system.clipboard.mime"));
        assert!(desktop_names.contains(&"system.clipboard.clear"));
        let desktop_events = desktop_caps
            .iter()
            .find(|d| d.namespace == "system.events")
            .expect("desktop host must advertise system.events");
        assert_eq!(desktop_events.backend, "linux/pactl+diff");
    }

    #[test]
    fn dry_run_receipts_cover_audio_appearance_clock_and_clipboard() {
        // Desktop adapter with pinned probe for deterministic cross-platform dry-run tests.
        let desktop_probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("GNOME".into()),
            has_pactl_devices: true,
            has_gsettings: true,
            has_timedatectl: true,
            has_wl_clipboard: true,
            ..ProbeSignals::default()
        });
        let adapter = LinuxAdapter::with_namespace_probe(InitSystem::Systemd, desktop_probe);

        // 1. Audio master volume (percentage syntax) & mute toggle + keyed item receipt
        let vol_r = adapter
            .namespace_set(
                &NamespacePath::parse("audio.volume").unwrap(),
                &["50%".into()],
                None,
                true,
            )
            .unwrap();
        assert!(vol_r.dry_run);
        assert_eq!(vol_r.outcome, "planned_dry_run");
        assert_eq!(vol_r.current, Some(json!(0.5)));
        assert!(
            vol_r
                .native_action
                .as_deref()
                .unwrap()
                .contains("pactl set-sink-volume @DEFAULT_SINK@ 50%")
        );

        let mute_r = adapter
            .namespace_set(
                &NamespacePath::parse("audio.muted").unwrap(),
                &["toggle".into()],
                None,
                true,
            )
            .unwrap();
        assert_eq!(mute_r.outcome, "planned_dry_run");
        assert_eq!(mute_r.current, Some(json!(true)));

        let sample_dev = AudioDeviceRecord {
            id: "speakers".into(),
            native_id: "alsa_output.pci.analog".into(),
            name: "Speakers".into(),
            direction: AudioDirection::Playback,
            is_default: true,
            connected: true,
            volume: 0.7,
            muted: false,
            channels: 2,
            layout: "stereo".into(),
            sample_rate_hz: 48_000,
        };
        let (item_r, prog, cmd_args) = plan_audio_device_item_set(
            AudioBackend::PulsePactl,
            &NamespacePath::parse("audio.devices.playback/speakers.volume").unwrap(),
            &sample_dev,
            &["0.35".into()],
            true,
        )
        .unwrap();
        assert_eq!(item_r.outcome, "planned_dry_run");
        assert_eq!(prog, "pactl");
        assert_eq!(cmd_args, vec!["set-sink-volume", "alsa_output.pci.analog", "35%"]);

        // 2. Appearance (desktop theme, wallpaper, and headless TTY color)
        let theme_r = adapter
            .namespace_set(
                &NamespacePath::parse("appearance.theme").unwrap(),
                &["dark".into()],
                None,
                true,
            )
            .unwrap();
        assert_eq!(theme_r.outcome, "planned_dry_run");
        assert!(
            theme_r
                .native_action
                .as_deref()
                .unwrap()
                .contains("gsettings set org.gnome.desktop.interface color-scheme prefer-dark")
        );

        let wp_r = adapter
            .namespace_set(
                &NamespacePath::parse("appearance.background.image").unwrap(),
                &["/home/leo/wall.png".into(), "contain".into()],
                None,
                true,
            )
            .unwrap();
        assert_eq!(wp_r.outcome, "planned_dry_run");
        assert_eq!(
            wp_r.current,
            Some(json!({"value": "/home/leo/wall.png", "fit": "contain"}))
        );

        let headless = LinuxAdapter::with_namespace_probe(
            InitSystem::Systemd,
            LinuxNamespaceProbe::headless_stone(),
        );
        let tty_bg = headless
            .namespace_set(
                &NamespacePath::parse("appearance.background.color").unwrap(),
                &["slate".into()],
                None,
                true,
            )
            .unwrap();
        assert_eq!(tty_bg.outcome, "planned_dry_run");
        assert_eq!(tty_bg.current, Some(json!("#708090")));
        assert!(tty_bg.native_action.as_deref().unwrap().contains("OSC 11"));

        // 3. Clock (timezone set + NTP sync action)
        let tz_r = headless
            .namespace_set(
                &NamespacePath::parse("clock.timezone").unwrap(),
                &["America/New_York".into()],
                None,
                true,
            )
            .unwrap();
        assert_eq!(tz_r.outcome, "planned_dry_run");
        assert!(tz_r.elevation_required);
        assert_eq!(
            tz_r.native_action.as_deref(),
            Some("timedatectl set-timezone America/New_York")
        );

        let sync_r = headless
            .namespace_run(
                &NamespacePath::parse("clock.sync").unwrap(),
                &["pool.ntp.org".into()],
                true,
            )
            .unwrap();
        assert_eq!(sync_r.outcome, "planned_dry_run");
        assert!(sync_r.elevation_required);
        assert!(
            sync_r
                .native_action
                .as_deref()
                .unwrap()
                .contains("pool.ntp.org")
        );

        // 4. Clipboard (set blob + clear action)
        let clip_set = adapter
            .namespace_set(
                &NamespacePath::parse("clipboard").unwrap(),
                &[],
                Some(("image/png", &[0x89, b'P', b'N', b'G'])),
                true,
            )
            .unwrap();
        assert_eq!(clip_set.outcome, "planned_dry_run");
        assert_eq!(
            clip_set.native_action.as_deref(),
            Some("wl-copy --type image/png")
        );

        let clip_clear = adapter
            .namespace_run(&NamespacePath::parse("clipboard.clear").unwrap(), &[], true)
            .unwrap();
        assert_eq!(clip_clear.outcome, "planned_dry_run");
        assert_eq!(clip_clear.native_action.as_deref(), Some("wl-copy --clear"));
    }

    #[test]
    fn headless_s2_engine_returns_sibling_hint_and_reads_clock_and_tty_appearance() {
        use s2_engine::{S2Engine, S2Response};
        use std::sync::Arc;

        let headless = Arc::new(LinuxAdapter::with_namespace_probe(
            InitSystem::Systemd,
            LinuxNamespaceProbe::headless_stone(),
        ));
        let engine = S2Engine::new(headless);

        // `s2 set appearance.background.image foo.jpg` -> CapabilityUnavailable + sibling hint
        let err = engine
            .execute_str("set appearance.background.image foo.jpg")
            .unwrap_err();
        match err {
            S2Error::CapabilityUnavailable {
                namespace,
                siblings,
                ..
            } => {
                assert_eq!(namespace, "system.appearance.background.image");
                assert_eq!(siblings, vec!["system.appearance.background.color"]);
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        // `s2 get appearance` returns only TTY color properties
        let resp = engine.execute_str("get appearance").unwrap();
        match resp {
            S2Response::NamespaceRead(report) => {
                assert_eq!(report.backend, "linux/tty-ansi");
                match report.value {
                    NamespaceValue::Subtree { entries } => {
                        assert!(entries.contains_key("background.color"));
                        assert!(entries.contains_key("foreground.color"));
                        assert!(!entries.contains_key("theme"));
                        assert!(!entries.contains_key("background.image"));
                    }
                    other => panic!("expected subtree, got {other:?}"),
                }
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }

        // `s2 get clock` works everywhere
        let clock_resp = engine.execute_str("get clock").unwrap();
        assert!(matches!(clock_resp, S2Response::NamespaceRead(_)));
    }

    #[test]
    fn pactl_parser_extracts_sample_spec_channel_layout_and_defaults() {
        let sinks = "\
Sink #10
\tState: RUNNING
\tName: alsa_output.pci-0000_00_1f.3.analog-stereo
\tDescription: Built-in Analog Stereo
\tSample Specification: float32le 2ch 48000Hz
\tChannel Map: front-left,front-right
\tMute: no
\tVolume: front-left: 65536 / 100% / 0.00 dB, front-right: 65536 / 100% / 0.00 dB

Sink #11
\tState: IDLE
\tName: alsa_output.pci-0000_01_00.1.hdmi-surround
\tDescription: HDMI Surround 5.1
\tSample Specification: s16le 6ch 48000Hz
\tChannel Map: front-left,front-right,front-center,lfe,rear-left,rear-right
\tMute: no
\tVolume: front-left: 65536 / 100% / 0.00 dB

Sink #12
\tState: SUSPENDED
\tName: alsa_output.usb-minimal.fallback
\tDescription: Minimal Fallback Sink
\tMute: no
\tVolume: front-left: 65536 / 100% / 0.00 dB
";
        let sources = "\
Source #20
\tState: RUNNING
\tName: alsa_input.usb-Shure_MV7-00.mono-fallback
\tDescription: Shure MV7
\tSample Specification: s16le 1ch 44100Hz
\tChannel Map: mono
\tMute: no
\tVolume: mono: 49152 / 75% / -7.50 dB
\tMonitor of Sink: n/a

Source #21
\tState: IDLE
\tName: alsa_input.pci-quad-array
\tDescription: Quad Mic Array
\tChannel Map: front-left,front-right,rear-left,rear-right
\tMute: no
\tVolume: front-left: 65536 / 100% / 0.00 dB
\tMonitor of Sink: n/a
";
        let defaults = PactlDefaults {
            default_sink: "alsa_output.pci-0000_00_1f.3.analog-stereo".into(),
            default_source: "alsa_input.usb-Shure_MV7-00.mono-fallback".into(),
        };

        let devs = parse_pactl_devices(sinks, sources, &defaults);
        assert_eq!(devs.len(), 5);

        // 2ch 48000Hz -> stereo
        assert_eq!(devs[0].id, "built-in-analog-stereo");
        assert_eq!(devs[0].channels, 2);
        assert_eq!(devs[0].layout, "stereo");
        assert_eq!(devs[0].sample_rate_hz, 48_000);

        // 6ch 48000Hz -> 5.1
        assert_eq!(devs[1].id, "hdmi-surround-5-1");
        assert_eq!(devs[1].channels, 6);
        assert_eq!(devs[1].layout, "5.1");
        assert_eq!(devs[1].sample_rate_hz, 48_000);

        // Absent Sample Specification & Channel Map -> sensible defaults 2 / stereo / 48000
        assert_eq!(devs[2].id, "minimal-fallback-sink");
        assert_eq!(devs[2].channels, 2);
        assert_eq!(devs[2].layout, "stereo");
        assert_eq!(devs[2].sample_rate_hz, 48_000);

        // 1ch 44100Hz -> mono
        assert_eq!(devs[3].id, "shure-mv7");
        assert_eq!(devs[3].direction, AudioDirection::Recording);
        assert_eq!(devs[3].channels, 1);
        assert_eq!(devs[3].layout, "mono");
        assert_eq!(devs[3].sample_rate_hz, 44_100);

        // Channel Map fallback when Sample Specification is absent -> 4ch / quad / 48000
        assert_eq!(devs[4].id, "quad-mic-array");
        assert_eq!(devs[4].channels, 4);
        assert_eq!(devs[4].layout, "quad");
        assert_eq!(devs[4].sample_rate_hz, 48_000);
    }

    #[test]
    fn decode_f32le_pcm_bytes_handles_exact_samples_alignment_and_non_finite() {
        let input_samples: [f32; 5] = [0.0, 0.5, -0.75, 1.0, f32::NAN];
        let mut raw = Vec::new();
        for s in input_samples {
            raw.extend_from_slice(&s.to_le_bytes());
        }
        // Append 3 unaligned trailing bytes that must be ignored cleanly.
        raw.extend_from_slice(&[0xDE, 0xAD, 0xBE]);

        let decoded = decode_f32le_pcm_bytes(&raw);
        assert_eq!(decoded.len(), 5);
        assert_eq!(decoded[0], 0.0);
        assert!((decoded[1] - 0.5).abs() < 1e-6);
        assert!((decoded[2] + 0.75).abs() < 1e-6);
        assert!((decoded[3] - 1.0).abs() < 1e-6);
        assert_eq!(decoded[4], 0.0, "NaN must be sanitized to 0.0");

        // Infinity sanitization + empty slice check.
        let mut inf_bytes = Vec::new();
        inf_bytes.extend_from_slice(&f32::INFINITY.to_le_bytes());
        inf_bytes.extend_from_slice(&f32::NEG_INFINITY.to_le_bytes());
        assert_eq!(decode_f32le_pcm_bytes(&inf_bytes), vec![0.0, 0.0]);
        assert!(decode_f32le_pcm_bytes(&[0x01, 0x02]).is_empty());
    }

    #[test]
    fn resolve_capture_target_name_and_command_builder() {
        // Playback appends `.monitor` and avoids double `.monitor.monitor`.
        assert_eq!(
            resolve_capture_target_name(
                "alsa_output.pci-0000_00_1f.3.analog-stereo",
                AudioDirection::Playback
            ),
            "alsa_output.pci-0000_00_1f.3.analog-stereo.monitor"
        );
        assert_eq!(
            resolve_capture_target_name(
                "alsa_output.pci-0000_00_1f.3.analog-stereo.monitor",
                AudioDirection::Playback
            ),
            "alsa_output.pci-0000_00_1f.3.analog-stereo.monitor"
        );
        // Recording preserves raw native_id without `.monitor`.
        assert_eq!(
            resolve_capture_target_name(
                "alsa_input.usb-Shure_MV7-00.mono-fallback",
                AudioDirection::Recording
            ),
            "alsa_input.usb-Shure_MV7-00.mono-fallback"
        );

        let (prog, args) = build_capture_command_args(
            AudioCaptureTool::Parec,
            "alsa_output.pci-0000_00_1f.3.analog-stereo",
            AudioDirection::Playback,
            48_000,
            6,
        );
        assert_eq!(prog, "parec");
        assert_eq!(
            args,
            vec![
                "--format=float32le",
                "--rate=48000",
                "--channels=6",
                "--latency-msec=20",
                "--device=alsa_output.pci-0000_00_1f.3.analog-stereo.monitor",
            ]
        );

        let (pw_prog, pw_args) = build_capture_command_args(
            AudioCaptureTool::PwRecord,
            "47",
            AudioDirection::Playback,
            48_000,
            2,
        );
        assert_eq!(pw_prog, "pw-record");
        assert_eq!(
            pw_args,
            vec![
                "--format=f32",
                "--rate=48000",
                "--channels=2",
                "--raw",
                "-P",
                "stream.capture.sink=true",
                "--target=47",
                "-",
            ]
        );
    }

    #[test]
    fn headless_linux_adapter_returns_capability_unavailable_on_start_audio_capture() {
        let headless = LinuxAdapter::with_namespace_probe(
            InitSystem::Systemd,
            LinuxNamespaceProbe::headless_stone(),
        );
        let (tx, _rx) = broadcast::channel::<Arc<RawAudioChunk>>(4);
        let stop = Arc::new(AtomicBool::new(false));

        let err = headless
            .start_audio_capture(None, AudioDirection::Playback, tx.clone(), Arc::clone(&stop))
            .unwrap_err();
        match err {
            S2Error::CapabilityUnavailable {
                namespace,
                reason,
                siblings,
                ..
            } => {
                assert_eq!(namespace, "system.audio.spectrum");
                assert!(
                    reason.contains("PipeWire") || reason.contains("PulseAudio"),
                    "unexpected reason: {reason}"
                );
                assert!(
                    siblings.iter().any(|s| s == "system.clock"),
                    "expected top-level sibling hints on headless host, got {siblings:?}"
                );
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        let rec_err = headless
            .start_audio_capture(
                Some("shure-mv7"),
                AudioDirection::Recording,
                tx,
                stop,
            )
            .unwrap_err();
        match rec_err {
            S2Error::CapabilityUnavailable { namespace, .. } => {
                assert_eq!(namespace, "system.audio.devices.recording/shure-mv7.spectrum");
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }
    }

    #[test]
    fn passive_proc_desktop_inference_prevents_gsettings_shadowing_kde_plasma() {
        assert_eq!(
            infer_desktop_from_process_names(["systemd", "kwin_wayland", "plasmashell"]),
            Some("KDE")
        );
        assert_eq!(
            infer_desktop_from_process_names(["systemd", "gnome-shell"]),
            Some("GNOME")
        );
        assert_eq!(
            infer_desktop_from_process_names(["systemd", "Hyprland"]),
            Some("Hyprland")
        );
        assert_eq!(infer_desktop_from_process_names(["systemd", "sshd"]), None);

        // On CachyOS KDE Plasma 6 with GTK/gsettings also installed, passive KDE inference
        // must select `KdePlasma` even when `XDG_CURRENT_DESKTOP` is unset over bare SSH.
        let probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            wayland_display: Some("wayland-1".into()),
            xdg_current_desktop: infer_desktop_from_process_names(["kwin_wayland", "plasmashell"])
                .map(str::to_owned),
            has_gsettings: true,
            has_kde_config: true,
            ..ProbeSignals::default()
        });
        assert_eq!(probe.appearance, AppearanceBackend::KdePlasma);

        // Plasma 6 `Colors:Window` BackgroundNormal luminance fallback
        assert_eq!(
            crate::desktop::kde::infer_theme_from_rgb_hex("#202326"),
            Some("dark")
        );
        assert_eq!(
            crate::desktop::kde::infer_theme_from_rgb_hex("#eff0f1"),
            Some("light")
        );
        assert_eq!(
            crate::desktop::kde::infer_theme_from_rgb_hex("invalid"),
            None
        );
    }

    #[test]
    fn alpine_busybox_openrc_ntpd_parsers_and_posix_clock_status() {
        // Standard Alpine `/etc/conf.d/ntpd`
        let alpine_confd = "\
# Configuration for /etc/init.d/ntpd
# NTPD_OPTS=\"-N -p commented.example\"
NTPD_OPTS=\"-N -p pool.ntp.org\"
";
        assert_eq!(
            parse_alpine_confd_ntpd_server(alpine_confd),
            Some("pool.ntp.org".to_owned())
        );

        // Single quotes, multiple -p flags, inline comment
        let single_quoted = "NTPD_OPTS='-N -p 0.alpine.pool.ntp.org -p 1.alpine.pool.ntp.org' # upstream";
        assert_eq!(
            parse_alpine_confd_ntpd_server(single_quoted),
            Some("0.alpine.pool.ntp.org".to_owned())
        );

        // Attached `-p<host>` and `export` form
        assert_eq!(
            parse_alpine_confd_ntpd_server("export NTPD_OPTS=\"-N -ptime.cloudflare.com\""),
            Some("time.cloudflare.com".to_owned())
        );

        // Missing `-p` or empty
        assert_eq!(parse_alpine_confd_ntpd_server("NTPD_OPTS=\"-N\""), None);
        assert_eq!(parse_alpine_confd_ntpd_server("NTPD_OPTS=\"-N -p\""), None);
        assert_eq!(parse_alpine_confd_ntpd_server("# comment only\n"), None);

        // `/etc/ntp.conf` server / pool parsing
        let ntp_conf = "\
# /etc/ntp.conf
driftfile /var/lib/ntp/ntp.drift
# server ignored.example
pool 0.alpine.pool.ntp.org iburst
server time.cloudflare.com iburst
";
        assert_eq!(
            parse_ntp_conf_server(ntp_conf),
            Some("0.alpine.pool.ntp.org".to_owned())
        );

        let ntp_conf_server = "\
# ipv4 server directive
server -4 time.nist.gov iburst
";
        assert_eq!(
            parse_ntp_conf_server(ntp_conf_server),
            Some("time.nist.gov".to_owned())
        );
        assert_eq!(
            parse_ntp_conf_server("# no active servers\ndriftfile /var/lib/ntp/drift\n"),
            None
        );

        // PosixClock fallback resolution: conf.d -> ntp.conf -> empty (when running), false when stopped
        assert_eq!(
            resolve_openrc_ntpd_status(true, Some(alpine_confd), Some(ntp_conf)),
            NtpStatus {
                synced: true,
                server: "pool.ntp.org".to_owned(),
            }
        );
        assert_eq!(
            resolve_openrc_ntpd_status(true, Some("NTPD_OPTS=\"-N\""), Some(ntp_conf)),
            NtpStatus {
                synced: true,
                server: "0.alpine.pool.ntp.org".to_owned(),
            }
        );
        assert_eq!(
            resolve_openrc_ntpd_status(true, None, None),
            NtpStatus {
                synced: true,
                server: String::new(),
            }
        );
        assert_eq!(
            resolve_openrc_ntpd_status(false, Some(alpine_confd), Some(ntp_conf)),
            NtpStatus {
                synced: false,
                server: String::new(),
            }
        );
    }

    #[test]
    fn get_console_namespace_from_handles_screen_mime_hints_and_vts_collection() {
        let root = std::env::temp_dir().join(format!(
            "s2-linux-ns-console-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let dev_root = root.join("dev");
        let sys_root = root.join("sys");
        fs::create_dir_all(&dev_root).unwrap();
        fs::create_dir_all(sys_root.join("class/tty/tty0")).unwrap();
        fs::write(sys_root.join("class/tty/tty0/active"), "tty1\n").unwrap();

        // 1x4 screen: "OK! " with green 'O','K', default '!',' '
        let vcsa1: Vec<u8> = vec![
            1, 4, 2, 0, // rows=1, cols=4, cursor=(2,0)
            b'O', 0x0A, b'K', 0x0A, b'!', 0x07, b' ', 0x07,
        ];
        fs::write(dev_root.join("vcsa1"), &vcsa1).unwrap();

        let probe = LinuxNamespaceProbe::headless_stone();

        let screen_path = NamespacePath::parse("console").unwrap();
        let rep = get_console_namespace_from(&probe, "stone", &screen_path, None, &dev_root, &sys_root)
            .expect("get system.console");
        assert_eq!(rep.namespace, "system.console");
        assert_eq!(rep.backend, "linux/vcsa+vcsu");
        match rep.value {
            NamespaceValue::ConsoleScreen(s) => {
                assert_eq!(s.id, "tty1");
                assert_eq!(s.lines, vec!["OK!"]);
            }
            other => panic!("expected ConsoleScreen, got {other:?}"),
        }

        let keyed_path = NamespacePath::parse("console/tty1").unwrap();
        let plain_rep = get_console_namespace_from(
            &probe,
            "stone",
            &keyed_path,
            Some("text/plain"),
            &dev_root,
            &sys_root,
        )
        .expect("get console/tty1 as text/plain");
        match plain_rep.value {
            NamespaceValue::Blob { mime, raw_bytes, .. } => {
                assert_eq!(mime, "text/plain");
                assert_eq!(raw_bytes, b"OK!");
            }
            other => panic!("expected Blob, got {other:?}"),
        }

        let ansi_rep = get_console_namespace_from(
            &probe,
            "stone",
            &keyed_path,
            Some("text/x-ansi"),
            &dev_root,
            &sys_root,
        )
        .expect("get console/tty1 as text/x-ansi");
        match ansi_rep.value {
            NamespaceValue::Blob { mime, text, .. } => {
                assert_eq!(mime, "text/x-ansi");
                assert!(text.unwrap_or_default().contains("\x1b[92;40mOK"));
            }
            other => panic!("expected Blob, got {other:?}"),
        }

        let vts_path = NamespacePath::parse("console.vts").unwrap();
        let vts_rep = get_console_namespace_from(&probe, "stone", &vts_path, None, &dev_root, &sys_root)
            .expect("get console.vts");
        assert_eq!(vts_rep.kind, NamespaceKind::Collection);
        match vts_rep.value {
            NamespaceValue::Subtree { entries } => {
                assert_eq!(entries.get("count"), Some(&json!(1)));
                assert_eq!(entries.get("active"), Some(&json!("tty1")));
            }
            other => panic!("expected Subtree, got {other:?}"),
        }

        let vt1_path = NamespacePath::parse("console.vts/tty1").unwrap();
        let vt1_rep = get_console_namespace_from(&probe, "stone", &vt1_path, None, &dev_root, &sys_root)
            .expect("get console.vts/tty1");
        match vt1_rep.value {
            NamespaceValue::Subtree { entries } => {
                assert_eq!(entries.get("id"), Some(&json!("tty1")));
                assert_eq!(entries.get("readable"), Some(&json!(true)));
            }
            other => panic!("expected Subtree, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn virtual_display_namespace_report_and_capabilities_are_zero_idle_and_read_only() {
        let root = std::env::temp_dir().join(format!(
            "s2-linux-ns-vd-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let hdmi = root.join("class/drm/card0-HDMI-A-2");
        fs::create_dir_all(&hdmi).unwrap();
        fs::write(hdmi.join("status"), "connected\n").unwrap();
        fs::write(hdmi.join("dpms"), "Off\n").unwrap();

        let available_probe = crate::desktop::probe_virtual_display_runtimes(&["weston", "Xvfb"]);
        let rep = get_virtual_display_namespace_from(&available_probe, &root);
        assert_eq!(rep.namespace, "system.display.virtual");
        assert_eq!(rep.backend, "linux/virtual-weston-headless");
        assert_eq!(rep.access, NamespaceAccess::Ro);
        match rep.value {
            NamespaceValue::Subtree { entries } => {
                assert_eq!(entries.get("active"), Some(&json!(false)));
                assert_eq!(entries.get("demand_activated"), Some(&json!(true)));
                assert_eq!(entries.get("available"), Some(&json!(true)));
                assert_eq!(
                    entries.get("backend"),
                    Some(&json!("linux/virtual-weston-headless"))
                );
                assert_eq!(
                    entries.get("detected_runtimes"),
                    Some(&json!(["weston", "Xvfb"]))
                );
                assert_eq!(
                    entries.get("drm_connected_outputs"),
                    Some(&json!(["HDMI-A-2"]))
                );
                assert_eq!(
                    entries.get("drm_dpms_sleeping"),
                    Some(&json!(["HDMI-A-2"]))
                );
                assert!(
                    entries
                        .get("note")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .contains("HDMI-A-2")
                );
            }
            other => panic!("expected Subtree, got {other:?}"),
        }

        let unavail_probe = crate::desktop::probe_virtual_display_runtimes(&[]);
        let unavail_rep = get_virtual_display_namespace_from(&unavail_probe, &root);
        match unavail_rep.value {
            NamespaceValue::Subtree { entries } => {
                assert_eq!(entries.get("active"), Some(&json!(false)));
                assert_eq!(entries.get("available"), Some(&json!(false)));
                assert_eq!(entries.get("detected_runtimes"), Some(&json!([])));
            }
            other => panic!("expected Subtree, got {other:?}"),
        }

        // Adapter-level integration: advertised in capabilities, readable via `display.virtual`, read-only on set.
        let headless = LinuxAdapter::with_namespace_probe(
            InitSystem::Systemd,
            LinuxNamespaceProbe::headless_stone(),
        );
        let caps = headless.namespace_capabilities();
        let vd_desc = caps
            .iter()
            .find(|d| d.namespace == "system.display.virtual")
            .expect("system.display.virtual descriptor");
        assert_eq!(vd_desc.access, NamespaceAccess::Ro);

        let vd_path = NamespacePath::parse("display.virtual").unwrap();
        let live_rep = headless.namespace_get(&vd_path, None).unwrap();
        assert_eq!(live_rep.namespace, "system.display.virtual");
        let set_err = headless
            .namespace_set(&vd_path, &["on".into()], None, true)
            .unwrap_err();
        assert!(matches!(set_err, S2Error::Query { .. }));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn plan_linux_set_hostname_covers_systemd_openrc_runit_nixos_and_validation() {
        // 1. systemd
        let (backend, action, declarative) =
            plan_linux_set_hostname(InitSystem::Systemd, false, "old-box", "node-01");
        assert_eq!(backend, "linux/hostnamectl");
        assert_eq!(action, "hostnamectl set-hostname node-01");
        assert!(!declarative);

        // 2. OpenRC
        let (backend, action, declarative) =
            plan_linux_set_hostname(InitSystem::OpenRc, false, "old-box", "alpine-01");
        assert_eq!(backend, "linux/openrc-hostname");
        assert_eq!(
            action,
            "printf '%s\\n' alpine-01 > /etc/hostname && hostname -F /etc/hostname"
        );
        assert!(!declarative);

        // 3. runit
        let (backend, action, declarative) =
            plan_linux_set_hostname(InitSystem::Runit, false, "old-box", "void-01");
        assert_eq!(backend, "linux/runit-hostname");
        assert_eq!(
            action,
            "printf '%s\\n' void-01 > /etc/hostname && hostname void-01"
        );
        assert!(!declarative);

        // 4. fallback (Unknown init)
        let (backend, action, declarative) =
            plan_linux_set_hostname(InitSystem::Unknown, false, "old-box", "box-01");
        assert_eq!(backend, "linux/hostname");
        assert_eq!(
            action,
            "printf '%s\\n' box-01 > /etc/hostname && hostname box-01"
        );
        assert!(!declarative);

        // 5. NixOS declarative (takes precedence even under systemd!)
        let (backend, action, declarative) =
            plan_linux_set_hostname(InitSystem::Systemd, true, "nixos-old", "nixos-01");
        assert_eq!(backend, "linux/nixos-declarative");
        assert!(declarative);
        assert!(action.contains("networking.hostName = \"nixos-01\";"));
        assert!(action.contains("sudo nixos-rebuild switch"));

        // 6. Dry-run receipt (zero mutation)
        let dry = set_system_name_with_context(
            InitSystem::Systemd,
            false,
            "old-box",
            "old-box",
            &["new-box".into()],
            true,
        )
        .expect("dry-run receipt");
        assert_eq!(dry.namespace, "system.name");
        assert_eq!(dry.verb, "set");
        assert!(dry.dry_run);
        assert_eq!(dry.outcome, "planned_dry_run");
        assert_eq!(dry.backend, "linux/hostnamectl");
        assert!(dry.elevation_required);
        assert_eq!(dry.previous, Some(json!("old-box")));
        assert_eq!(dry.current, Some(json!("new-box")));
        assert_eq!(
            dry.native_action.as_deref(),
            Some("hostnamectl set-hostname new-box")
        );
        assert_eq!(dry.inspect_cmd.as_deref(), Some("s2 get system.name"));
        assert!(dry.message.contains("mDNS"));

        // 7. NixOS live mutation refuses honestly with declarative instructions
        let nix_err = set_system_name_with_context(
            InitSystem::Systemd,
            true,
            "nixos-old",
            "nixos-old",
            &["nixos-01".into()],
            false,
        )
        .expect_err("NixOS live mutation must fail honestly");
        match nix_err {
            S2Error::CapabilityUnavailable {
                namespace, reason, ..
            } => {
                assert_eq!(namespace, "system.name");
                assert!(reason.contains("networking.hostName = \"nixos-01\";"));
                assert!(reason.contains("sudo nixos-rebuild switch"));
            }
            other => panic!("expected CapabilityUnavailable for NixOS, got {other:?}"),
        }

        // 8. No-op detection when already equal
        let noop = set_system_name_with_context(
            InitSystem::Systemd,
            false,
            "same-box",
            "same-box",
            &["same-box".into()],
            false,
        )
        .expect("no-op receipt");
        assert!(!noop.dry_run);
        assert_eq!(noop.outcome, "no_op");

        // 9. Invalid hostnames rejected cleanly
        for bad in ["bad;rm -rf /", "-bad", "bad-", "a.b", ""] {
            let err = set_system_name_with_context(
                InitSystem::Systemd,
                false,
                "old-box",
                "old-box",
                &[bad.into()],
                true,
            )
            .expect_err(&format!("expected `{bad}` to be rejected"));
            assert!(matches!(err, S2Error::Query { .. }));
        }
        let multi_err = set_system_name_with_context(
            InitSystem::Systemd,
            false,
            "old-box",
            "old-box",
            &["foo".into(), "bar".into()],
            true,
        )
        .expect_err("multiple args must be rejected");
        assert!(matches!(multi_err, S2Error::Query { .. }));

        // 10. Adapter capability advertisement matches init system
        let sd_adapter = LinuxAdapter::with_namespace_probe(
            InitSystem::Systemd,
            LinuxNamespaceProbe::headless_stone(),
        );
        let sd_caps = sd_adapter.namespace_capabilities();
        let name_cap = sd_caps
            .iter()
            .find(|d| d.namespace == "system.name")
            .expect("system.name capability");
        assert_eq!(name_cap.monikers, "hostname");
        assert_eq!(name_cap.access, NamespaceAccess::Rw);
        assert!(name_cap.elevation_required);
        if !detect_is_nixos() {
            assert_eq!(name_cap.backend, "linux/hostnamectl");
        }
    }
}
