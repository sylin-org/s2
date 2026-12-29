use crate::audio::devices::{read_audio_devices_pactl, read_audio_devices_wpctl};
use crate::command::{command_in_path, non_empty_env};
use std::fs;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PROBE_CACHE_TTL: Duration = Duration::from_secs(2);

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
    pub(crate) session: crate::audio::session::Session,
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
            session: crate::audio::session::Session::Caller,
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

/// Resolves the live or pinned probe, refreshing live probes after [`PROBE_CACHE_TTL`].
pub fn resolve_probe(cache: &Mutex<Option<CachedProbe>>) -> LinuxNamespaceProbe {
    if let Ok(guard) = cache.lock()
        && let Some(ref entry) = *guard
        && (entry.pinned
            || entry.captured_at.elapsed() < PROBE_CACHE_TTL && entry.probe.session.valid())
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

    let session = crate::audio::session::Session::current();
    let has_pactl_devices = if command_in_path("pactl") {
        read_audio_devices_pactl(&session)
            .map(|devs| !devs.is_empty())
            .unwrap_or(false)
    } else {
        false
    };

    let has_wpctl_devices = if !has_pactl_devices && command_in_path("wpctl") {
        read_audio_devices_wpctl(&session)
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

    let mut probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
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
    });
    probe.session = session;
    probe
}
