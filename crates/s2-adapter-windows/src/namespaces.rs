//! Native Win32 Tier-0 Wave-1 capability namespaces (`system.audio.*`,
//! `system.appearance.*`, `system.clock.*`, `system.clipboard.*`).
//!
//! Uses direct Win32 COM/WASAPI, Registry/DWM/SystemParametersInfoW, Win32 Time/`w32tm`,
//! and Win32 Clipboard APIs with localized, invariant-documented `unsafe` blocks.

use crate::identity::is_process_token_elevated;
use crate::win32_util::{
    OwnedRegKey, from_pwstr, from_wide_slice, read_reg_string, read_reg_u32, to_wide,
};
use s2_engine::{AudioCaptureInfo, RawAudioChunk, S2Error};
use s2_spec::{
    AudioChannelLayout, AudioDeviceRecord, AudioDirection, ClipboardMimeEntry, NamespaceAccess,
    NamespaceDescriptor, NamespaceKind, NamespacePath, NamespaceReadReport, NamespaceReceipt,
    NamespaceSensitivity, NamespaceValue, display_namespace_descriptors, normalize_color_token,
    power_namespace_descriptors, session_namespace_descriptors, substrate_namespace_descriptors,
    system_events_descriptor, system_name_descriptor, validate_hostname,
    wave1_namespace_descriptors,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{
    COLORREF, ERROR_ACCESS_DENIED, GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, POINT,
    RPC_E_CHANGED_MODE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{COLOR_DESKTOP, COLOR_HIGHLIGHT, GetSysColor, SetSysColors};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_ENDPOINT_CREATE_FAILED,
    AUDCLNT_E_RESOURCES_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IAudioCaptureClient,
    IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE, eCapture, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCreateKeyExW, RegSetValueExW,
};
use windows::Win32::System::SystemInformation::{
    ComputerNamePhysicalDnsHostname, GetLocalTime, GetSystemTime, SetComputerNameExW,
};
use windows::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation, GetTimeZoneInformation,
    TIME_ZONE_INFORMATION,
};
use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SPI_GETDESKWALLPAPER, SPI_SETDESKWALLPAPER,
    SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageTimeoutW,
    SystemParametersInfoW, WM_SETTINGCHANGE,
};
use windows::core::{BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR};

pub const AUDIO_BACKEND: &str = "windows/wasapi";
pub const APPEARANCE_BACKEND: &str = "windows/dwm+desktop";
pub const CLOCK_BACKEND: &str = "windows/win32-clock+w32tm";
pub const CLIPBOARD_BACKEND: &str = "windows/win32-clipboard";
pub const DISPLAY_BACKEND: &str = "windows/gdi";
pub const HOSTNAME_BACKEND: &str = "windows/win32-computer-name";
pub const EVENTS_BACKEND: &str = "windows/mmdevice+registry";

const HOST_LABEL: &str = "windows";

// ============================================================================
// Capability Catalog & Dispatchers
// ============================================================================

pub fn namespace_capabilities() -> Vec<NamespaceDescriptor> {
    let mut caps = wave1_namespace_descriptors(
        AUDIO_BACKEND,
        APPEARANCE_BACKEND,
        CLOCK_BACKEND,
        CLIPBOARD_BACKEND,
    );
    caps.extend(display_namespace_descriptors(DISPLAY_BACKEND));
    let vd = crate::display::probe_virtual_display_status();
    caps.push(s2_spec::virtual_display_descriptor(
        vd.backend,
        true,
        vd.available,
        Some(crate::display::VIRTUAL_DISPLAY_SETUP_ITEM_ID),
        vd.reason.as_deref(),
    ));
    caps.push(system_name_descriptor(HOSTNAME_BACKEND));
    caps.extend(power_namespace_descriptors(
        crate::operator::POWER_BACKEND,
        crate::operator::supports_suspend(),
    ));
    caps.extend(session_namespace_descriptors(
        crate::operator::SESSION_BACKEND,
        crate::operator::read_session_overview().lock_supported,
    ));
    let (_, restart_supported) = crate::operator::detect_substrate_supervisor();
    caps.extend(substrate_namespace_descriptors(
        crate::operator::SUBSTRATE_BACKEND,
        restart_supported,
    ));
    let has_winget = crate::packages::find_winget_exe().is_some();
    caps.extend(s2_spec::packages_namespace_descriptors(
        crate::packages::PACKAGES_BACKEND,
        has_winget,
        has_winget,
    ));
    caps.extend(s2_spec::update_namespace_descriptors(
        crate::packages::UPDATE_BACKEND,
        true,
    ));
    caps.push(system_events_descriptor(EVENTS_BACKEND));
    caps
}

pub fn namespace_audio_devices() -> Result<Vec<AudioDeviceRecord>, S2Error> {
    audio::collect_audio_devices()
}

pub fn start_audio_capture(
    device_key: Option<&str>,
    direction: AudioDirection,
    tx: broadcast::Sender<Arc<RawAudioChunk>>,
    stop: Arc<AtomicBool>,
) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
    audio::start_audio_capture(device_key, direction, tx, stop)
}

pub fn namespace_clipboard_mimes() -> Result<Vec<ClipboardMimeEntry>, S2Error> {
    clipboard::collect_clipboard_mimes()
}

pub fn namespace_get(
    path: &NamespacePath,
    mime_hint: Option<&str>,
) -> Result<NamespaceReadReport, S2Error> {
    // Slash-keyed collection item reads: `system.audio.devices[.playback|.recording]/<id>[.<member>]`
    if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key)
        && matches!(
            col.as_str(),
            "system.audio.devices"
                | "system.audio.devices.playback"
                | "system.audio.devices.recording"
        )
    {
        return audio::get_audio_device_item(path, col, item_key);
    }

    match path.canonical.as_str() {
        // ---- system.name ----
        "system.name" | "system.host.name" => Ok(system_name::get_system_name_report()),

        // ---- system.audio ----
        "system.audio" => audio::get_audio_subtree(),
        "system.audio.volume" => audio::get_default_volume(),
        "system.audio.muted" => audio::get_default_muted(),
        "system.audio.device.playback" => audio::get_default_device(AudioDirection::Playback),
        "system.audio.device.recording" => audio::get_default_device(AudioDirection::Recording),

        // ---- system.appearance ----
        "system.appearance" => appearance::get_appearance_subtree(),
        "system.appearance.theme" => appearance::get_theme_report(),
        "system.appearance.background.image" => appearance::get_wallpaper_report(),
        "system.appearance.background.color" => appearance::get_background_color_report(),
        "system.appearance.foreground.color" => appearance::get_foreground_color_report(),

        // ---- system.clock ----
        "system.clock" => clock::get_clock_subtree(),
        "system.clock.utc" => clock::get_utc_report(),
        "system.clock.local" => clock::get_local_report(),
        "system.clock.timezone" => clock::get_timezone_report(),
        "system.clock.ntp.synced" => clock::get_ntp_synced_report(),
        "system.clock.ntp.server" => clock::get_ntp_server_report(),

        // ---- system.clipboard ----
        "system.clipboard" => clipboard::get_clipboard_report(mime_hint),
        "system.clipboard.mime" => clipboard::get_clipboard_mime_report(),

        // ---- system.display.virtual ----
        "system.display.virtual" => Ok(build_virtual_display_read_report(
            &crate::display::probe_virtual_display_status(),
        )),

        other => Err(S2Error::CapabilityUnavailable {
            namespace: other.to_owned(),
            host: HOST_LABEL.into(),
            reason: format!("capability `{other}` is not available on this Windows host"),
            siblings: Vec::new(),
        }),
    }
}

pub fn namespace_set(
    path: &NamespacePath,
    args: &[String],
    blob: Option<(&str, &[u8])>,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    // Slash-keyed audio device item mutations
    if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key)
        && matches!(
            col.as_str(),
            "system.audio.devices"
                | "system.audio.devices.playback"
                | "system.audio.devices.recording"
        )
    {
        return audio::set_audio_device_item(path, col, item_key, args, dry_run);
    }

    match path.canonical.as_str() {
        // ---- system.name ----
        "system.name" | "system.host.name" => system_name::set_system_name(args, dry_run),

        // ---- system.audio ----
        "system.audio.volume" => audio::set_default_volume(args, dry_run),
        "system.audio.muted" => audio::set_default_muted(args, dry_run),
        "system.audio.device.playback" => {
            audio::set_default_device(AudioDirection::Playback, args, dry_run)
        }
        "system.audio.device.recording" => {
            audio::set_default_device(AudioDirection::Recording, args, dry_run)
        }

        // ---- system.appearance ----
        "system.appearance.theme" => appearance::set_theme(args, dry_run),
        "system.appearance.background.image" => appearance::set_wallpaper(args, dry_run),
        "system.appearance.background.color" => appearance::set_background_color(args, dry_run),
        "system.appearance.foreground.color" => appearance::set_foreground_color(args, dry_run),

        // ---- system.clock ----
        "system.clock.timezone" => clock::set_timezone(args, dry_run),

        // ---- system.clipboard ----
        "system.clipboard" => clipboard::set_clipboard(args, blob, dry_run),

        // ---- explicitly read-only capabilities ----
        "system.audio"
        | "system.audio.devices"
        | "system.audio.devices.playback"
        | "system.audio.devices.recording"
        | "system.appearance"
        | "system.clock"
        | "system.clock.utc"
        | "system.clock.local"
        | "system.clock.ntp.synced"
        | "system.clock.ntp.server"
        | "system.clipboard.mime"
        | "system.display"
        | "system.display.monitors"
        | "system.display.capture"
        | "system.display.preview"
        | "system.display.virtual"
        | "system.events" => Err(S2Error::Query {
            domain: path.canonical.clone(),
            message: format!("capability `{}` is read-only (`access=ro`)", path.canonical),
            hint: format!("Read it with `s2 get {}`.", path.canonical),
        }),

        other => Err(S2Error::CapabilityUnavailable {
            namespace: other.to_owned(),
            host: HOST_LABEL.into(),
            reason: format!("capability `{other}` is not writable on this Windows host"),
            siblings: Vec::new(),
        }),
    }
}

pub fn namespace_run(
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    match path.canonical.as_str() {
        "system.clock.sync" => clock::run_clock_sync(args, dry_run),
        "system.clipboard.clear" => clipboard::run_clipboard_clear(dry_run),
        other => {
            if namespace_capabilities()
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
                Err(S2Error::CapabilityUnavailable {
                    namespace: other.to_owned(),
                    host: HOST_LABEL.into(),
                    reason: format!("action `{other}` is not available on this Windows host"),
                    siblings: Vec::new(),
                })
            }
        }
    }
}

// ============================================================================
// Shared Parsing & Registry Write Helpers
// ============================================================================

/// Parses a scalar volume token (`0.0..=1.0`) or percentage (`0%..=100%`) into `0.0..=1.0`.
pub(crate) fn parse_volume_level(ns: &str, raw: &str) -> Result<f64, S2Error> {
    let trimmed = raw.trim();
    let val = if let Some(pct_str) = trimmed.strip_suffix('%') {
        let pct: f64 = pct_str.trim().parse().map_err(|_| S2Error::Query {
            domain: ns.to_owned(),
            message: format!("invalid percentage `{raw}` for `{ns}`"),
            hint: "Expected a float in `0.0..=1.0` (e.g. `0.5`) or percentage (`50%`).".into(),
        })?;
        if !pct.is_finite() || !(0.0..=100.0).contains(&pct) {
            return Err(S2Error::Query {
                domain: ns.to_owned(),
                message: format!("percentage `{raw}` out of range for `{ns}`"),
                hint: "Expected a percentage between `0%` and `100%`.".into(),
            });
        }
        pct / 100.0
    } else {
        let f: f64 = trimmed.parse().map_err(|_| S2Error::Query {
            domain: ns.to_owned(),
            message: format!("invalid float `{raw}` for `{ns}`"),
            hint: "Expected a float in `0.0..=1.0` (e.g. `0.5`) or percentage (`50%`).".into(),
        })?;
        if !f.is_finite() || !(0.0..=1.0).contains(&f) {
            return Err(S2Error::Query {
                domain: ns.to_owned(),
                message: format!("value `{raw}` out of range for `{ns}`"),
                hint: "Expected a float in `0.0..=1.0` (e.g. `0.0`, `0.5`, `1.0`) or `0%..=100%`."
                    .into(),
            });
        }
        f
    };
    Ok((val * 1000.0).round() / 1000.0)
}

/// Parses a mute boolean token (`true|false|on|off|1|0|yes|no|toggle`).
pub(crate) fn parse_mute_token(ns: &str, raw: &str, current: bool) -> Result<bool, S2Error> {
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

/// Converts an OS audio device friendly name into a clean, deterministic, shell-safe ASCII slug.
pub(crate) fn slugify_device_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_dash = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "audio-device".into()
    } else {
        out
    }
}

/// Assigns deterministic deduplicated slugs (`foo`, `foo-2`, `foo-3`, ...) across a sequence of names.
pub(crate) fn deduplicate_slugs<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut base_counts: HashMap<String, usize> = HashMap::new();
    let mut used: HashSet<String> = HashSet::new();
    let mut out = Vec::new();

    for name in names {
        let base = slugify_device_name(name);
        let count = base_counts.entry(base.clone()).or_insert(0);
        *count += 1;

        let mut candidate = if *count == 1 {
            base.clone()
        } else {
            format!("{base}-{count}")
        };
        while !used.insert(candidate.clone()) {
            *count += 1;
            candidate = format!("{base}-{count}");
        }
        out.push(candidate);
    }
    out
}

/// Parses a `#rrggbb` normalized hex color string into `(r, g, b)` bytes.
pub(crate) fn parse_hex_rgb(hex: &str) -> Result<(u8, u8, u8), S2Error> {
    let h = hex.strip_prefix('#').unwrap_or(hex);
    if h.len() != 6 {
        return Err(S2Error::Adapter(format!("malformed hex color `{hex}`")));
    }
    let r = u8::from_str_radix(&h[0..2], 16)
        .map_err(|_| S2Error::Adapter(format!("invalid red channel in `{hex}`")))?;
    let g = u8::from_str_radix(&h[2..4], 16)
        .map_err(|_| S2Error::Adapter(format!("invalid green channel in `{hex}`")))?;
    let b = u8::from_str_radix(&h[4..6], 16)
        .map_err(|_| S2Error::Adapter(format!("invalid blue channel in `{hex}`")))?;
    Ok((r, g, b))
}

fn write_reg_u32(root: HKEY, subkey: &str, value_name: &str, data: u32) -> Result<(), S2Error> {
    let subkey_w = to_wide(subkey);
    let value_w = to_wide(value_name);
    let mut hkey = HKEY::default();
    // SAFETY: `subkey_w` is NUL-terminated UTF-16; `hkey` receives the opened handle.
    let status = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(S2Error::Adapter(format!(
            "RegCreateKeyExW(`{subkey}`) failed: {status:?}"
        )));
    }
    let _guard = OwnedRegKey(hkey);
    let bytes = data.to_le_bytes();
    // SAFETY: `hkey` is open for `KEY_SET_VALUE`, `value_w` is NUL-terminated, `bytes` is 4 bytes.
    let status = unsafe {
        RegSetValueExW(
            hkey,
            PCWSTR(value_w.as_ptr()),
            Some(0),
            REG_DWORD,
            Some(&bytes),
        )
    };
    if status.is_err() {
        return Err(S2Error::Adapter(format!(
            "RegSetValueExW(`{subkey}\\{value_name}`) failed: {status:?}"
        )));
    }
    Ok(())
}

fn write_reg_string(root: HKEY, subkey: &str, value_name: &str, data: &str) -> Result<(), S2Error> {
    let subkey_w = to_wide(subkey);
    let value_w = to_wide(value_name);
    let data_w = to_wide(data);
    let mut hkey = HKEY::default();
    // SAFETY: `subkey_w` is NUL-terminated UTF-16; `hkey` receives the opened handle.
    let status = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(S2Error::Adapter(format!(
            "RegCreateKeyExW(`{subkey}`) failed: {status:?}"
        )));
    }
    let _guard = OwnedRegKey(hkey);
    // SAFETY: `data_w` is a valid slice of `u16`; viewing its raw bytes as `&[u8]` is safe.
    let byte_slice =
        unsafe { std::slice::from_raw_parts(data_w.as_ptr().cast::<u8>(), data_w.len() * 2) };
    // SAFETY: `hkey` is open for `KEY_SET_VALUE`, `value_w` is NUL-terminated, `byte_slice` is valid.
    let status = unsafe {
        RegSetValueExW(
            hkey,
            PCWSTR(value_w.as_ptr()),
            Some(0),
            REG_SZ,
            Some(byte_slice),
        )
    };
    if status.is_err() {
        return Err(S2Error::Adapter(format!(
            "RegSetValueExW(`{subkey}\\{value_name}`) failed: {status:?}"
        )));
    }
    Ok(())
}

fn broadcast_setting_change(section: &str) {
    let section_w = to_wide(section);
    // SAFETY: `section_w` stays alive for the duration of the synchronous `SendMessageTimeoutW` call.
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(section_w.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            2_000,
            None,
        );
    }
}

fn elapsed_ms(t0: Instant) -> u64 {
    t0.elapsed().as_millis().min(u64::MAX as u128) as u64
}

pub(crate) fn build_virtual_display_read_report(
    status: &crate::display::WindowsVirtualDisplayStatus,
) -> NamespaceReadReport {
    let mut entries = BTreeMap::new();
    entries.insert("active".into(), serde_json::json!(status.active));
    entries.insert("demand_activated".into(), serde_json::json!(true));
    entries.insert("available".into(), serde_json::json!(status.available));
    entries.insert(
        "physical_monitors".into(),
        serde_json::json!(status.physical_monitors),
    );
    entries.insert(
        "virtual_drivers".into(),
        serde_json::json!(status.virtual_drivers),
    );
    entries.insert("backend".into(), serde_json::json!(status.backend));

    NamespaceReadReport {
        namespace: "system.display.virtual".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Secret,
        backend: status.backend.to_owned(),
        value: NamespaceValue::Subtree { entries },
    }
}

// ============================================================================
// 0. system.name — Win32 Computer Name (GetComputerNameExW / SetComputerNameExW)
// ============================================================================

mod system_name {
    use super::*;

    pub(super) fn get_system_name_report() -> NamespaceReadReport {
        let value = crate::host::read_hostname();
        NamespaceReadReport {
            namespace: "system.name".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Privileged,
            backend: HOSTNAME_BACKEND.into(),
            value: NamespaceValue::String { value },
        }
    }

    fn set_physical_dns_hostname(target: &str) -> Result<(), S2Error> {
        let wide = to_wide(target);
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 string buffer for the call duration.
        let res =
            unsafe { SetComputerNameExW(ComputerNamePhysicalDnsHostname, PCWSTR(wide.as_ptr())) };
        match res {
            Ok(()) => Ok(()),
            Err(err) => {
                if err.code() == ERROR_ACCESS_DENIED.to_hresult() {
                    Err(S2Error::Adapter(format!(
                        "elevation required (ERROR_ACCESS_DENIED): failed to rename Windows host to `{target}` via SetComputerNameExW; re-run from an Administrator terminal"
                    )))
                } else {
                    Err(S2Error::Adapter(format!(
                        "SetComputerNameExW(ComputerNamePhysicalDnsHostname, \"{target}\") failed: {err}"
                    )))
                }
            }
        }
    }

    pub(super) fn set_system_name(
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

        let native_action =
            format!("SetComputerNameExW(ComputerNamePhysicalDnsHostname, \"{target}\")");

        if dry_run {
            // Dry-run performs ZERO Win32 calls.
            let prev = std::env::var("COMPUTERNAME")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let prev_display = prev.as_deref().unwrap_or("localhost");
            let message = if prev.as_deref() == Some(target.as_str()) {
                format!(
                    "Dry-run plan: host is already named `{target}`; no change required (reboot required for full Windows DNS hostname convergence when renaming)"
                )
            } else {
                format!(
                    "Dry-run plan: would rename Windows host `{prev_display}` -> `{target}` via `{native_action}` (requires Administrator elevation; reboot required for full Windows DNS hostname convergence and mDNS/Koi re-registration)"
                )
            };
            return Ok(NamespaceReceipt {
                namespace: "system.name".into(),
                verb: "set".into(),
                dry_run: true,
                outcome: "planned_dry_run".into(),
                backend: HOSTNAME_BACKEND.into(),
                elevation_required: true,
                elapsed_ms: 0,
                previous: prev.map(|p| serde_json::json!(p)),
                current: Some(serde_json::json!(target)),
                message,
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.name".into()),
            });
        }

        let current = crate::host::read_hostname();
        if current == target {
            return Ok(NamespaceReceipt {
                namespace: "system.name".into(),
                verb: "set".into(),
                dry_run: false,
                outcome: "no_op".into(),
                backend: HOSTNAME_BACKEND.into(),
                elevation_required: true,
                elapsed_ms: 0,
                previous: Some(serde_json::json!(current)),
                current: Some(serde_json::json!(target)),
                message: format!("Host is already named `{target}`; no change required."),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.name".into()),
            });
        }

        let t0 = Instant::now();
        set_physical_dns_hostname(&target)?;

        Ok(NamespaceReceipt {
            namespace: "system.name".into(),
            verb: "set".into(),
            dry_run: false,
            outcome: "applied_pending_reboot".into(),
            backend: HOSTNAME_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!(current)),
            current: Some(serde_json::json!(target)),
            message: format!(
                "Updated Windows physical DNS hostname `{current}` -> `{target}`; reboot required for full Windows DNS hostname convergence and mDNS/Koi re-registration"
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.name".into()),
        })
    }
}

// ============================================================================
// 1. system.audio.* — Pure Win32 Core Audio / WASAPI COM
// ============================================================================

mod audio {
    use super::*;

    /// CLSID_CPolicyConfigClient `{870af99c-171d-4f9e-af0d-e63df40c2bc9}`
    const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    /// IID_IPolicyConfig `{f8679f50-850a-41cf-9c72-430f290290c8}`
    const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

    pub(crate) const WAVE_FORMAT_PCM_TAG: u16 = 0x0001;
    pub(crate) const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 0x0003;
    pub(crate) const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;

    /// `KSDATAFORMAT_SUBTYPE_PCM` `{00000001-0000-0010-8000-00aa00389b71}`
    pub(crate) const KSDATAFORMAT_SUBTYPE_PCM_GUID: GUID =
        GUID::from_u128(0x0000_0001_0000_0010_8000_00aa_0038_9b71);
    /// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` `{00000003-0000-0010-8000-00aa00389b71}`
    pub(crate) const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID: GUID =
        GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71);

    /// Shared-mode WASAPI ring buffer duration in 100ns `REFERENCE_TIME` units (50 ms).
    const WASAPI_BUFFER_DURATION_HNS: i64 = 500_000;
    /// Idle loopback silence emit threshold so spectrum visualizers smoothly decay to `0.0`.
    const LOOPBACK_SILENCE_THRESHOLD: Duration = Duration::from_millis(35);
    /// Idle poll sleep interval between WASAPI packet drains (~0% idle CPU).
    const CAPTURE_POLL_SLEEP: Duration = Duration::from_millis(8);
    /// Number of zero frames emitted in a synthetic silence chunk when loopback is idle.
    const SILENCE_CHUNK_FRAMES: usize = 512;

    /// RAII guard for a `WAVEFORMATEX` buffer allocated by `IAudioClient::GetMixFormat`.
    struct OwnedWaveFormat(*mut WAVEFORMATEX);

    impl OwnedWaveFormat {
        fn as_ptr(&self) -> *const WAVEFORMATEX {
            self.0.cast_const()
        }
    }

    impl Drop for OwnedWaveFormat {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated via `CoTaskMemAlloc` by `IAudioClient::GetMixFormat`.
                unsafe {
                    CoTaskMemFree(Some(self.0.cast()));
                }
            }
        }
    }

    /// Decodable shared-mode WASAPI sample encodings.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum WasapiSampleFormat {
        Float32,
        Pcm16,
        Pcm32,
    }

    impl WasapiSampleFormat {
        pub(crate) const fn bytes_per_sample(self) -> usize {
            match self {
                Self::Float32 | Self::Pcm32 => 4,
                Self::Pcm16 => 2,
            }
        }
    }

    pub(crate) fn detect_sample_format(
        w_format_tag: u16,
        bits_per_sample: u16,
        sub_format: Option<GUID>,
    ) -> Result<WasapiSampleFormat, S2Error> {
        match w_format_tag {
            WAVE_FORMAT_IEEE_FLOAT_TAG if bits_per_sample == 32 => Ok(WasapiSampleFormat::Float32),
            WAVE_FORMAT_PCM_TAG if bits_per_sample == 16 => Ok(WasapiSampleFormat::Pcm16),
            WAVE_FORMAT_PCM_TAG if bits_per_sample == 32 => Ok(WasapiSampleFormat::Pcm32),
            WAVE_FORMAT_EXTENSIBLE_TAG => {
                let Some(guid) = sub_format else {
                    return Err(S2Error::Adapter(
                        "WASAPI WAVEFORMATEXTENSIBLE missing SubFormat GUID (cbSize < 22)".into(),
                    ));
                };
                if guid == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID && bits_per_sample == 32 {
                    Ok(WasapiSampleFormat::Float32)
                } else if guid == KSDATAFORMAT_SUBTYPE_PCM_GUID && bits_per_sample == 16 {
                    Ok(WasapiSampleFormat::Pcm16)
                } else if guid == KSDATAFORMAT_SUBTYPE_PCM_GUID && bits_per_sample == 32 {
                    Ok(WasapiSampleFormat::Pcm32)
                } else {
                    Err(S2Error::Adapter(format!(
                        "unsupported WASAPI extensible SubFormat {guid:?} ({bits_per_sample}-bit)"
                    )))
                }
            }
            other => Err(S2Error::Adapter(format!(
                "unsupported WASAPI format tag 0x{other:04x} ({bits_per_sample}-bit)"
            ))),
        }
    }

    /// Parses a `WAVEFORMATEX` (and trailing `WAVEFORMATEXTENSIBLE` if present) using unaligned reads.
    ///
    /// Returns `(channels, sample_rate_hz, block_align, sample_format)`.
    pub(crate) fn parse_waveformat_ex(
        raw: *const WAVEFORMATEX,
    ) -> Result<(u8, u32, u16, WasapiSampleFormat), S2Error> {
        if raw.is_null() {
            return Err(S2Error::Adapter(
                "IAudioClient::GetMixFormat returned null WAVEFORMATEX".into(),
            ));
        }
        // SAFETY: `raw` is non-null and points to a valid `WAVEFORMATEX`; `read_unaligned` avoids
        // unaligned reference UB on `#[repr(C, packed(1))]`.
        let fmt = unsafe { raw.read_unaligned() };
        let w_format_tag = fmt.wFormatTag;
        let n_channels = fmt.nChannels;
        let sample_rate_hz = fmt.nSamplesPerSec;
        let block_align = fmt.nBlockAlign;
        let bits_per_sample = fmt.wBitsPerSample;
        let cb_size = fmt.cbSize;

        if n_channels == 0 {
            return Err(S2Error::Adapter(
                "WASAPI mix format reported 0 channels".into(),
            ));
        }
        if sample_rate_hz == 0 {
            return Err(S2Error::Adapter(
                "WASAPI mix format reported 0 Hz sample rate".into(),
            ));
        }

        let sub_format = if w_format_tag == WAVE_FORMAT_EXTENSIBLE_TAG && cb_size >= 22 {
            // SAFETY: `cbSize >= 22` guarantees the trailing `WAVEFORMATEXTENSIBLE` fields
            // (`Samples`, `dwChannelMask`, `SubFormat`) are present immediately after `Format`.
            let ext = unsafe { raw.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned() };
            Some(ext.SubFormat)
        } else {
            None
        };

        let sample_format = detect_sample_format(w_format_tag, bits_per_sample, sub_format)?;
        let channels = n_channels.min(u8::MAX as u16) as u8;
        let min_block_align = usize::from(channels) * sample_format.bytes_per_sample();
        if usize::from(block_align) < min_block_align {
            return Err(S2Error::Adapter(format!(
                "WASAPI mix format nBlockAlign ({block_align}) smaller than frame size ({min_block_align})"
            )));
        }

        Ok((channels, sample_rate_hz, block_align, sample_format))
    }

    /// Decodes raw WASAPI capture buffer bytes into interleaved normalized `f32` samples (`-1.0..=1.0`).
    pub(crate) fn decode_wasapi_buffer(
        bytes: &[u8],
        frames: usize,
        channels: usize,
        format: WasapiSampleFormat,
        silent: bool,
    ) -> Vec<f32> {
        let total_samples = frames.saturating_mul(channels);
        if total_samples == 0 {
            return Vec::new();
        }
        if silent {
            return vec![0.0_f32; total_samples];
        }

        let mut out = Vec::with_capacity(total_samples);
        match format {
            WasapiSampleFormat::Float32 => {
                for &chunk in bytes.as_chunks::<4>().0.iter().take(total_samples) {
                    let s = f32::from_ne_bytes(chunk);
                    out.push(if s.is_finite() {
                        s.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    });
                }
            }
            WasapiSampleFormat::Pcm16 => {
                for &chunk in bytes.as_chunks::<2>().0.iter().take(total_samples) {
                    let v = i16::from_ne_bytes(chunk);
                    out.push(f32::from(v) / 32_768.0_f32);
                }
            }
            WasapiSampleFormat::Pcm32 => {
                for &chunk in bytes.as_chunks::<4>().0.iter().take(total_samples) {
                    let v = i32::from_ne_bytes(chunk);
                    out.push((v as f32) / 2_147_483_648.0_f32);
                }
            }
        }
        out
    }

    /// Minimal COM vtable for Windows `IPolicyConfig` exposing `SetDefaultEndpoint` at slot 13.
    #[repr(C)]
    struct IPolicyConfigVtbl {
        _query_interface:
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        _add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        // Slots 3..=12: GetMixFormat, GetDeviceFormat, ResetDeviceFormat, SetDeviceFormat,
        // GetProcessingPeriod, SetProcessingPeriod, GetShareMode, SetShareMode,
        // GetPropertyValue, SetPropertyValue.
        _reserved: [*const c_void; 10],
        // Slot 13: SetDefaultEndpoint(PCWSTR wszDeviceId, ERole eRole) -> HRESULT
        set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
    }

    struct OwnedPolicyConfig(*mut *const IPolicyConfigVtbl);

    impl Drop for OwnedPolicyConfig {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is a valid COM interface pointer obtained from `QueryInterface`.
                unsafe {
                    let vtbl = &**self.0;
                    (vtbl.release)(self.0.cast());
                }
            }
        }
    }

    /// RAII COM thread initialization guard handling `RPC_E_CHANGED_MODE` safely.
    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        fn init() -> Result<Self, S2Error> {
            // SAFETY: Calling `CoInitializeEx` on the current thread is always safe.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr.is_ok() {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                // Thread already initialized COM in STA mode; reuse it without uninitializing.
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(S2Error::Adapter(format!(
                    "CoInitializeEx failed with HRESULT 0x{:08x}",
                    hr.0 as u32
                )))
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                // SAFETY: Matched 1-to-1 with a successful `CoInitializeEx` on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    fn create_enumerator() -> Result<IMMDeviceEnumerator, S2Error> {
        // SAFETY: COM is initialized on the calling thread via `ComGuard`.
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|e| S2Error::Adapter(format!("CoCreateInstance(MMDeviceEnumerator): {e}")))
    }

    fn read_device_id(dev: &IMMDevice) -> Result<String, S2Error> {
        // SAFETY: `GetId` allocates a CoTaskMem UTF-16 string; we copy and free it immediately.
        unsafe {
            let pwstr = dev
                .GetId()
                .map_err(|e| S2Error::Adapter(format!("IMMDevice::GetId failed: {e}")))?;
            let id = from_pwstr(pwstr);
            CoTaskMemFree(Some(pwstr.0.cast()));
            Ok(id)
        }
    }

    fn read_device_friendly_name(dev: &IMMDevice) -> Option<String> {
        // SAFETY: `OpenPropertyStore` and `GetValue` are standard COM calls; `PROPVARIANT` clears on drop.
        unsafe {
            let store = dev.OpenPropertyStore(STGM_READ).ok()?;
            let prop = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
            let s = prop.to_string();
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    }

    fn read_endpoint_volume_and_mute(dev: &IMMDevice) -> (f64, bool) {
        // SAFETY: `Activate` returns a COM `IAudioEndpointVolume` pointer managed by `windows-rs`.
        let Ok(ep_vol) = (unsafe { dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }) else {
            return (0.0, false);
        };
        // SAFETY: `ep_vol` is a valid COM interface.
        let scalar = unsafe { ep_vol.GetMasterVolumeLevelScalar() }.unwrap_or(0.0);
        let volume = (f64::from(scalar).clamp(0.0, 1.0) * 1000.0).round() / 1000.0;
        let muted = unsafe { ep_vol.GetMute() }
            .map(|b| b.as_bool())
            .unwrap_or(false);
        (volume, muted)
    }

    fn activate_endpoint_volume_by_id(
        enumerator: &IMMDeviceEnumerator,
        native_id: &str,
    ) -> Result<IAudioEndpointVolume, S2Error> {
        let wide_id = to_wide(native_id);
        // SAFETY: `wide_id` is NUL-terminated UTF-16; `enumerator` is valid under active COM.
        let dev = unsafe { enumerator.GetDevice(PCWSTR(wide_id.as_ptr())) }.map_err(|e| {
            S2Error::Adapter(format!("IMMDeviceEnumerator::GetDevice(`{native_id}`): {e}"))
        })?;
        // SAFETY: `dev` is a valid `IMMDevice`.
        unsafe { dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }.map_err(|e| {
            S2Error::Adapter(format!(
                "IMMDevice::Activate(IAudioEndpointVolume) for `{native_id}`: {e}"
            ))
        })
    }

    fn activate_default_playback_volume(
        enumerator: &IMMDeviceEnumerator,
    ) -> Result<(String, IAudioEndpointVolume), S2Error> {
        // SAFETY: `enumerator` is valid under active COM.
        let dev = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(|e| {
            S2Error::Adapter(format!(
                "no active default playback audio endpoint found: {e}"
            ))
        })?;
        let native_id = read_device_id(&dev)?;
        // SAFETY: `dev` is a valid `IMMDevice`.
        let ep_vol = unsafe { dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }.map_err(
            |e| S2Error::Adapter(format!("IMMDevice::Activate(IAudioEndpointVolume): {e}")),
        )?;
        Ok((native_id, ep_vol))
    }

    fn read_endpoint_mix_format(dev: &IMMDevice) -> (u8, String, u32) {
        let fallback = || (2u8, "stereo".to_owned(), 48_000u32);
        // SAFETY: `Activate` returns a COM `IAudioClient` managed by `windows-rs`.
        let Ok(client) = (unsafe { dev.Activate::<IAudioClient>(CLSCTX_ALL, None) }) else {
            return fallback();
        };
        // SAFETY: `GetMixFormat` allocates a `WAVEFORMATEX` freed on drop by `OwnedWaveFormat`.
        let Ok(raw_fmt) = (unsafe { client.GetMixFormat() }) else {
            return fallback();
        };
        if raw_fmt.is_null() {
            return fallback();
        }
        let owned = OwnedWaveFormat(raw_fmt);
        // SAFETY: `owned` is non-null and valid; `read_unaligned` handles `packed(1)` safely.
        let fmt = unsafe { owned.as_ptr().read_unaligned() };
        let channels = if fmt.nChannels == 0 {
            2u8
        } else {
            fmt.nChannels.min(u8::MAX as u16) as u8
        };
        let sample_rate_hz = if fmt.nSamplesPerSec == 0 {
            48_000
        } else {
            fmt.nSamplesPerSec
        };
        let layout = AudioChannelLayout::from_channel_count(channels)
            .as_str()
            .to_owned();
        (channels, layout, sample_rate_hz)
    }

    struct RawAudioEndpoint {
        native_id: String,
        name: String,
        direction: AudioDirection,
        is_default: bool,
        volume: f64,
        muted: bool,
        channels: u8,
        layout: String,
        sample_rate_hz: u32,
    }

    fn enumerate_flow(
        enumerator: &IMMDeviceEnumerator,
        flow: EDataFlow,
        direction: AudioDirection,
    ) -> Result<Vec<RawAudioEndpoint>, S2Error> {
        let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
            .ok()
            .and_then(|d| read_device_id(&d).ok());

        // SAFETY: `enumerator` is valid under active COM.
        let collection =
            unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }.map_err(|e| {
                S2Error::Adapter(format!("IMMDeviceEnumerator::EnumAudioEndpoints: {e}"))
            })?;
        // SAFETY: `collection` is a valid `IMMDeviceCollection`.
        let count = unsafe { collection.GetCount() }.map_err(|e| {
            S2Error::Adapter(format!("IMMDeviceCollection::GetCount: {e}"))
        })?;

        let mut raw_entries = Vec::with_capacity(count as usize);
        for i in 0..count {
            // SAFETY: `i < count`.
            let Ok(dev) = (unsafe { collection.Item(i) }) else {
                continue;
            };
            let Ok(native_id) = read_device_id(&dev) else {
                continue;
            };
            let name = read_device_friendly_name(&dev).unwrap_or_else(|| native_id.clone());
            let (volume, muted) = read_endpoint_volume_and_mute(&dev);
            let (channels, layout, sample_rate_hz) = read_endpoint_mix_format(&dev);
            let is_default = default_id
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case(&native_id));
            raw_entries.push(RawAudioEndpoint {
                native_id,
                name,
                direction,
                is_default,
                volume,
                muted,
                channels,
                layout,
                sample_rate_hz,
            });
        }
        Ok(raw_entries)
    }

    pub fn collect_audio_devices() -> Result<Vec<AudioDeviceRecord>, S2Error> {
        let _com = ComGuard::init()?;
        let enumerator = create_enumerator()?;

        let mut raw = Vec::new();
        raw.extend(enumerate_flow(&enumerator, eRender, AudioDirection::Playback)?);
        raw.extend(enumerate_flow(&enumerator, eCapture, AudioDirection::Recording)?);

        let slugs = deduplicate_slugs(raw.iter().map(|ep| ep.name.as_str()));
        let records = raw
            .into_iter()
            .zip(slugs)
            .map(|(ep, id)| AudioDeviceRecord {
                id,
                native_id: ep.native_id,
                name: ep.name,
                direction: ep.direction,
                is_default: ep.is_default,
                connected: true,
                volume: ep.volume,
                muted: ep.muted,
                channels: ep.channels,
                layout: ep.layout,
                sample_rate_hz: ep.sample_rate_hz,
            })
            .collect();
        Ok(records)
    }

    fn find_device<'a>(
        devices: &'a [AudioDeviceRecord],
        direction: Option<AudioDirection>,
        query: &str,
    ) -> Option<&'a AudioDeviceRecord> {
        let filtered = || {
            devices
                .iter()
                .filter(|d| direction.is_none_or(|dir| d.direction == dir))
        };
        filtered()
            .find(|d| d.id.eq_ignore_ascii_case(query))
            .or_else(|| filtered().find(|d| d.native_id.eq_ignore_ascii_case(query)))
            .or_else(|| filtered().find(|d| d.name.eq_ignore_ascii_case(query)))
    }

    fn set_default_endpoint_com(native_id: &str) -> Result<(), S2Error> {
        let _com = ComGuard::init()?;
        // SAFETY: COM is initialized; we request `IUnknown` then `QueryInterface` for `IID_POLICY_CONFIG`.
        let unk: IUnknown = unsafe { CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL) }
            .map_err(|e| {
                S2Error::Adapter(format!(
                    "CoCreateInstance(CPolicyConfigClient) failed: {e}"
                ))
            })?;

        let mut raw_ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: `unk` is a valid `IUnknown`; `QueryInterface` writes `raw_ptr` on `S_OK`.
        let hr = unsafe { unk.query(&IID_POLICY_CONFIG, &mut raw_ptr) };
        if hr.is_err() || raw_ptr.is_null() {
            return Err(S2Error::Adapter(format!(
                "QueryInterface(IPolicyConfig) failed: HRESULT 0x{:08x}",
                hr.0 as u32
            )));
        }
        let policy = OwnedPolicyConfig(raw_ptr.cast::<*const IPolicyConfigVtbl>());
        let wide_id = to_wide(native_id);

        for role in [eConsole, eMultimedia, eCommunications] {
            // SAFETY: `policy.0` is a valid `IPolicyConfig` COM object; slot 13 is `SetDefaultEndpoint`.
            let hr = unsafe {
                let vtbl = &**policy.0;
                (vtbl.set_default_endpoint)(policy.0.cast(), PCWSTR(wide_id.as_ptr()), role)
            };
            if hr.is_err() {
                return Err(S2Error::Adapter(format!(
                    "IPolicyConfig::SetDefaultEndpoint(`{native_id}`, role={}) failed: HRESULT 0x{:08x}",
                    role.0, hr.0 as u32
                )));
            }
        }
        Ok(())
    }

    pub fn get_audio_subtree() -> Result<NamespaceReadReport, S2Error> {
        let devices = collect_audio_devices()?;
        let default_playback = devices
            .iter()
            .find(|d| d.direction == AudioDirection::Playback && d.is_default);
        let default_recording = devices
            .iter()
            .find(|d| d.direction == AudioDirection::Recording && d.is_default);
        let playback_count = devices
            .iter()
            .filter(|d| d.direction == AudioDirection::Playback)
            .count();
        let recording_count = devices
            .iter()
            .filter(|d| d.direction == AudioDirection::Recording)
            .count();

        let mut entries = BTreeMap::new();
        entries.insert(
            "volume".into(),
            default_playback
                .map(|d| serde_json::json!(d.volume))
                .unwrap_or(serde_json::Value::Null),
        );
        entries.insert(
            "muted".into(),
            default_playback
                .map(|d| serde_json::json!(d.muted))
                .unwrap_or(serde_json::Value::Null),
        );
        entries.insert(
            "playback".into(),
            default_playback
                .map(|d| serde_json::json!(d.id))
                .unwrap_or(serde_json::Value::Null),
        );
        entries.insert(
            "recording".into(),
            default_recording
                .map(|d| serde_json::json!(d.id))
                .unwrap_or(serde_json::Value::Null),
        );
        entries.insert("playback_count".into(), serde_json::json!(playback_count));
        entries.insert("recording_count".into(), serde_json::json!(recording_count));

        Ok(NamespaceReadReport {
            namespace: "system.audio".into(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Control,
            backend: AUDIO_BACKEND.into(),
            value: NamespaceValue::Subtree { entries },
        })
    }

    pub fn get_default_volume() -> Result<NamespaceReadReport, S2Error> {
        let _com = ComGuard::init()?;
        let enumerator = create_enumerator()?;
        let (_, ep_vol) = activate_default_playback_volume(&enumerator)?;
        // SAFETY: `ep_vol` is a valid `IAudioEndpointVolume`.
        let scalar = unsafe { ep_vol.GetMasterVolumeLevelScalar() }.map_err(|e| {
            S2Error::Adapter(format!("GetMasterVolumeLevelScalar failed: {e}"))
        })?;
        let volume = (f64::from(scalar).clamp(0.0, 1.0) * 1000.0).round() / 1000.0;
        Ok(NamespaceReadReport {
            namespace: "system.audio.volume".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend: AUDIO_BACKEND.into(),
            value: NamespaceValue::Float { value: volume },
        })
    }

    pub fn get_default_muted() -> Result<NamespaceReadReport, S2Error> {
        let _com = ComGuard::init()?;
        let enumerator = create_enumerator()?;
        let (_, ep_vol) = activate_default_playback_volume(&enumerator)?;
        // SAFETY: `ep_vol` is a valid `IAudioEndpointVolume`.
        let muted = unsafe { ep_vol.GetMute() }
            .map(|b| b.as_bool())
            .map_err(|e| S2Error::Adapter(format!("GetMute failed: {e}")))?;
        Ok(NamespaceReadReport {
            namespace: "system.audio.muted".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend: AUDIO_BACKEND.into(),
            value: NamespaceValue::Bool { value: muted },
        })
    }

    pub fn get_default_device(dir: AudioDirection) -> Result<NamespaceReadReport, S2Error> {
        let devices = collect_audio_devices()?;
        let ns = match dir {
            AudioDirection::Playback => "system.audio.device.playback",
            AudioDirection::Recording => "system.audio.device.recording",
        };
        let id = devices
            .into_iter()
            .find(|d| d.direction == dir && d.is_default)
            .map(|d| d.id)
            .unwrap_or_default();
        Ok(NamespaceReadReport {
            namespace: ns.into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend: AUDIO_BACKEND.into(),
            value: NamespaceValue::String { value: id },
        })
    }

    pub fn get_audio_device_item(
        path: &NamespacePath,
        col: &str,
        item_key: &str,
    ) -> Result<NamespaceReadReport, S2Error> {
        let dir = match col {
            "system.audio.devices.playback" => Some(AudioDirection::Playback),
            "system.audio.devices.recording" => Some(AudioDirection::Recording),
            _ => None,
        };
        let devices = collect_audio_devices()?;
        let dev = find_device(&devices, dir, item_key).ok_or_else(|| S2Error::NotFound {
            domain: col.to_owned(),
            id: item_key.to_owned(),
        })?;

        match path.member.as_deref() {
            None => {
                let mut entries = BTreeMap::new();
                entries.insert("id".into(), serde_json::json!(dev.id));
                entries.insert("native_id".into(), serde_json::json!(dev.native_id));
                entries.insert("name".into(), serde_json::json!(dev.name));
                entries.insert("direction".into(), serde_json::json!(dev.direction));
                entries.insert("is_default".into(), serde_json::json!(dev.is_default));
                entries.insert("connected".into(), serde_json::json!(dev.connected));
                entries.insert("volume".into(), serde_json::json!(dev.volume));
                entries.insert("muted".into(), serde_json::json!(dev.muted));
                entries.insert("channels".into(), serde_json::json!(dev.channels));
                entries.insert("layout".into(), serde_json::json!(dev.layout));
                entries.insert(
                    "sample_rate_hz".into(),
                    serde_json::json!(dev.sample_rate_hz),
                );
                Ok(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Public,
                    backend: AUDIO_BACKEND.into(),
                    value: NamespaceValue::Subtree { entries },
                })
            }
            Some("volume") => Ok(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: AUDIO_BACKEND.into(),
                value: NamespaceValue::Float { value: dev.volume },
            }),
            Some("muted") => Ok(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: AUDIO_BACKEND.into(),
                value: NamespaceValue::Bool { value: dev.muted },
            }),
            Some(other) => Err(S2Error::CapabilityUnavailable {
                namespace: path.canonical.clone(),
                host: HOST_LABEL.into(),
                reason: format!(
                    "audio device item `{item_key}` does not expose property `{other}` (supported: volume, muted)"
                ),
                siblings: Vec::new(),
            }),
        }
    }

    pub fn set_default_volume(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let t0 = Instant::now();
        let raw_val = args.first().ok_or_else(|| S2Error::Parse {
            message: "missing volume level for `system.audio.volume`".into(),
            hint: "Example: `s2 set audio.volume 0.5` or `s2 set audio.volume 50%`".into(),
        })?;
        let level = parse_volume_level("system.audio.volume", raw_val)?;

        let _com = ComGuard::init()?;
        let enumerator = create_enumerator()?;
        let (native_id, ep_vol) = activate_default_playback_volume(&enumerator)?;
        // SAFETY: `ep_vol` is valid under active COM.
        let prev_scalar = unsafe { ep_vol.GetMasterVolumeLevelScalar() }.unwrap_or(0.0);
        let prev = (f64::from(prev_scalar).clamp(0.0, 1.0) * 1000.0).round() / 1000.0;

        if !dry_run {
            // SAFETY: `ep_vol` is valid; null event context GUID is permitted by WASAPI.
            unsafe { ep_vol.SetMasterVolumeLevelScalar(level as f32, std::ptr::null()) }.map_err(
                |e| S2Error::Adapter(format!("SetMasterVolumeLevelScalar failed: {e}")),
            )?;
        }

        Ok(NamespaceReceipt {
            namespace: "system.audio.volume".into(),
            verb: "set".into(),
            dry_run,
            outcome: if dry_run { "planned_dry_run" } else { "applied" }.into(),
            backend: AUDIO_BACKEND.into(),
            elevation_required: false,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!(prev)),
            current: Some(serde_json::json!(level)),
            message: format!(
                "{} master audio volume -> {level:.3}",
                if dry_run { "Dry-run plan: would set" } else { "Set" }
            ),
            native_action: Some(format!(
                "IAudioEndpointVolume::SetMasterVolumeLevelScalar({native_id}, {level:.3})"
            )),
            inspect_cmd: Some("s2 get system.audio.volume".into()),
        })
    }

    pub fn set_default_muted(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let t0 = Instant::now();
        let raw_val = args.first().ok_or_else(|| S2Error::Parse {
            message: "missing mute state for `system.audio.muted`".into(),
            hint: "Example: `s2 set audio.muted true` (accepts true|false|on|off|toggle)".into(),
        })?;

        let _com = ComGuard::init()?;
        let enumerator = create_enumerator()?;
        let (native_id, ep_vol) = activate_default_playback_volume(&enumerator)?;
        // SAFETY: `ep_vol` is valid under active COM.
        let prev = unsafe { ep_vol.GetMute() }
            .map(|b| b.as_bool())
            .unwrap_or(false);
        let target = parse_mute_token("system.audio.muted", raw_val, prev)?;

        if !dry_run {
            // SAFETY: `ep_vol` is valid; null event context GUID is permitted by WASAPI.
            unsafe { ep_vol.SetMute(target, std::ptr::null()) }
                .map_err(|e| S2Error::Adapter(format!("SetMute failed: {e}")))?;
        }

        Ok(NamespaceReceipt {
            namespace: "system.audio.muted".into(),
            verb: "set".into(),
            dry_run,
            outcome: if dry_run { "planned_dry_run" } else { "applied" }.into(),
            backend: AUDIO_BACKEND.into(),
            elevation_required: false,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!(prev)),
            current: Some(serde_json::json!(target)),
            message: format!(
                "{} master audio mute -> {target}",
                if dry_run { "Dry-run plan: would set" } else { "Set" }
            ),
            native_action: Some(format!("IAudioEndpointVolume::SetMute({native_id}, {target})")),
            inspect_cmd: Some("s2 get system.audio.muted".into()),
        })
    }

    pub fn set_audio_device_item(
        path: &NamespacePath,
        col: &str,
        item_key: &str,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let t0 = Instant::now();
        let dir = match col {
            "system.audio.devices.playback" => Some(AudioDirection::Playback),
            "system.audio.devices.recording" => Some(AudioDirection::Recording),
            _ => None,
        };
        let devices = collect_audio_devices()?;
        let dev = find_device(&devices, dir, item_key)
            .ok_or_else(|| S2Error::NotFound {
                domain: col.to_owned(),
                id: item_key.to_owned(),
            })?
            .clone();

        let raw_val = args.first().ok_or_else(|| S2Error::Parse {
            message: format!("missing value for `set {}`", path.canonical),
            hint: format!("Example: `s2 set {} 0.5`", path.canonical),
        })?;

        match path.member.as_deref() {
            Some("volume") => {
                let level = parse_volume_level(&path.canonical, raw_val)?;
                if !dry_run {
                    let _com = ComGuard::init()?;
                    let enumerator = create_enumerator()?;
                    let ep_vol = activate_endpoint_volume_by_id(&enumerator, &dev.native_id)?;
                    // SAFETY: `ep_vol` is valid under active COM.
                    unsafe { ep_vol.SetMasterVolumeLevelScalar(level as f32, std::ptr::null()) }
                        .map_err(|e| {
                            S2Error::Adapter(format!("SetMasterVolumeLevelScalar failed: {e}"))
                        })?;
                }
                Ok(NamespaceReceipt {
                    namespace: path.canonical.clone(),
                    verb: "set".into(),
                    dry_run,
                    outcome: if dry_run { "planned_dry_run" } else { "applied" }.into(),
                    backend: AUDIO_BACKEND.into(),
                    elevation_required: false,
                    elapsed_ms: elapsed_ms(t0),
                    previous: Some(serde_json::json!(dev.volume)),
                    current: Some(serde_json::json!(level)),
                    message: format!(
                        "{} volume for `{}` ({}) -> {level:.3}",
                        if dry_run { "Dry-run plan: would set" } else { "Set" },
                        dev.id,
                        dev.name
                    ),
                    native_action: Some(format!(
                        "IAudioEndpointVolume::SetMasterVolumeLevelScalar({}, {level:.3})",
                        dev.native_id
                    )),
                    inspect_cmd: Some(format!("s2 get {}", path.canonical)),
                })
            }
            Some("muted") => {
                let target = parse_mute_token(&path.canonical, raw_val, dev.muted)?;
                if !dry_run {
                    let _com = ComGuard::init()?;
                    let enumerator = create_enumerator()?;
                    let ep_vol = activate_endpoint_volume_by_id(&enumerator, &dev.native_id)?;
                    // SAFETY: `ep_vol` is valid under active COM.
                    unsafe { ep_vol.SetMute(target, std::ptr::null()) }
                        .map_err(|e| S2Error::Adapter(format!("SetMute failed: {e}")))?;
                }
                Ok(NamespaceReceipt {
                    namespace: path.canonical.clone(),
                    verb: "set".into(),
                    dry_run,
                    outcome: if dry_run { "planned_dry_run" } else { "applied" }.into(),
                    backend: AUDIO_BACKEND.into(),
                    elevation_required: false,
                    elapsed_ms: elapsed_ms(t0),
                    previous: Some(serde_json::json!(dev.muted)),
                    current: Some(serde_json::json!(target)),
                    message: format!(
                        "{} mute state for `{}` ({}) -> {target}",
                        if dry_run { "Dry-run plan: would set" } else { "Set" },
                        dev.id,
                        dev.name
                    ),
                    native_action: Some(format!(
                        "IAudioEndpointVolume::SetMute({}, {target})",
                        dev.native_id
                    )),
                    inspect_cmd: Some(format!("s2 get {}", path.canonical)),
                })
            }
            _ => Err(S2Error::CapabilityUnavailable {
                namespace: path.canonical.clone(),
                host: HOST_LABEL.into(),
                reason: "only `.volume` and `.muted` are writable on audio device items".into(),
                siblings: Vec::new(),
            }),
        }
    }

    pub fn set_default_device(
        dir: AudioDirection,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let t0 = Instant::now();
        let (ns, col) = match dir {
            AudioDirection::Playback => (
                "system.audio.device.playback",
                "system.audio.devices.playback",
            ),
            AudioDirection::Recording => (
                "system.audio.device.recording",
                "system.audio.devices.recording",
            ),
        };
        let target_query = args.first().ok_or_else(|| S2Error::Parse {
            message: format!("missing target device id for `{ns}`"),
            hint: format!("List valid IDs with `s2 {col} select id,name`."),
        })?;

        let devices = collect_audio_devices()?;
        let prev_id = devices
            .iter()
            .find(|d| d.direction == dir && d.is_default)
            .map(|d| d.id.clone());
        let target = find_device(&devices, Some(dir), target_query)
            .ok_or_else(|| S2Error::NotFound {
                domain: col.to_owned(),
                id: target_query.to_owned(),
            })?
            .clone();

        if !dry_run {
            set_default_endpoint_com(&target.native_id)?;
        }

        Ok(NamespaceReceipt {
            namespace: ns.into(),
            verb: "set".into(),
            dry_run,
            outcome: if dry_run { "planned_dry_run" } else { "applied" }.into(),
            backend: AUDIO_BACKEND.into(),
            elevation_required: false,
            elapsed_ms: elapsed_ms(t0),
            previous: prev_id.map(|id| serde_json::json!(id)),
            current: Some(serde_json::json!(target.id)),
            message: format!(
                "{} default {} device -> `{}` ({})",
                if dry_run { "Dry-run plan: would set" } else { "Set" },
                dir.as_str(),
                target.id,
                target.name
            ),
            native_action: Some(format!(
                "IPolicyConfig::SetDefaultEndpoint({}, eConsole|eMultimedia|eCommunications)",
                target.native_id
            )),
            inspect_cmd: Some(format!("s2 get {ns}")),
        })
    }

    fn resolve_capture_endpoint(
        device_key: Option<&str>,
        direction: AudioDirection,
    ) -> Result<(String, String), S2Error> {
        let trimmed_key = device_key.map(str::trim).filter(|s| !s.is_empty());
        let devices = collect_audio_devices()?;

        if let Some(key) = trimmed_key {
            let domain = match direction {
                AudioDirection::Playback => "system.audio.devices.playback",
                AudioDirection::Recording => "system.audio.devices.recording",
            };
            let target = find_device(&devices, Some(direction), key).ok_or_else(|| {
                S2Error::NotFound {
                    domain: domain.to_owned(),
                    id: key.to_owned(),
                }
            })?;
            return Ok((target.id.clone(), target.native_id.clone()));
        }

        if let Some(default_dev) = devices
            .iter()
            .find(|d| d.direction == direction && d.is_default)
        {
            return Ok((default_dev.id.clone(), default_dev.native_id.clone()));
        }

        // Direct WASAPI fallback for the default console endpoint.
        let _com = ComGuard::init()?;
        let enumerator = create_enumerator()?;
        let flow = match direction {
            AudioDirection::Playback => eRender,
            AudioDirection::Recording => eCapture,
        };
        // SAFETY: `enumerator` is valid under active COM.
        let dev = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }.map_err(|e| {
            S2Error::Adapter(format!(
                "no active default {} audio endpoint found: {e}",
                direction.as_str()
            ))
        })?;
        let native_id = read_device_id(&dev)?;
        let friendly = read_device_friendly_name(&dev).unwrap_or_else(|| native_id.clone());
        Ok((slugify_device_name(&friendly), native_id))
    }

    fn init_wasapi_capture_client(
        native_id: &str,
        direction: AudioDirection,
    ) -> Result<(IAudioClient, IAudioCaptureClient, u8, u32, WasapiSampleFormat), S2Error> {
        let enumerator = create_enumerator()?;
        let wide_id = to_wide(native_id);
        // SAFETY: `wide_id` is NUL-terminated UTF-16; `enumerator` is valid under active COM.
        let dev = unsafe { enumerator.GetDevice(PCWSTR(wide_id.as_ptr())) }.map_err(|e| {
            S2Error::Adapter(format!("IMMDeviceEnumerator::GetDevice(`{native_id}`): {e}"))
        })?;

        // SAFETY: `dev` is a valid `IMMDevice`.
        let audio_client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }.map_err(|e| {
            S2Error::Adapter(format!(
                "IMMDevice::Activate(IAudioClient) for `{native_id}`: {e}"
            ))
        })?;

        // SAFETY: `GetMixFormat` allocates a `WAVEFORMATEX` freed on drop by `OwnedWaveFormat`.
        let raw_fmt = unsafe { audio_client.GetMixFormat() }.map_err(|e| {
            S2Error::Adapter(format!("IAudioClient::GetMixFormat for `{native_id}`: {e}"))
        })?;
        let owned_fmt = OwnedWaveFormat(raw_fmt);
        let (channels, sample_rate_hz, _block_align, sample_format) =
            parse_waveformat_ex(owned_fmt.as_ptr())?;

        let stream_flags = match direction {
            AudioDirection::Playback => AUDCLNT_STREAMFLAGS_LOOPBACK,
            AudioDirection::Recording => 0,
        };

        // SAFETY: `owned_fmt.as_ptr()` stays valid for the duration of `Initialize`.
        unsafe {
            audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                stream_flags,
                WASAPI_BUFFER_DURATION_HNS,
                0,
                owned_fmt.as_ptr(),
                None,
            )
        }
        .map_err(|e| {
            S2Error::Adapter(format!(
                "IAudioClient::Initialize(shared, flags=0x{stream_flags:x}) for `{native_id}`: {e}"
            ))
        })?;
        drop(owned_fmt);

        // SAFETY: `audio_client` is initialized; `GetService` resolves `IAudioCaptureClient`.
        let capture_client: IAudioCaptureClient =
            unsafe { audio_client.GetService() }.map_err(|e| {
                S2Error::Adapter(format!(
                    "IAudioClient::GetService(IAudioCaptureClient) for `{native_id}`: {e}"
                ))
            })?;

        // SAFETY: `audio_client` is initialized and ready to stream.
        unsafe { audio_client.Start() }.map_err(|e| {
            S2Error::Adapter(format!("IAudioClient::Start for `{native_id}`: {e}"))
        })?;

        Ok((
            audio_client,
            capture_client,
            channels,
            sample_rate_hz,
            sample_format,
        ))
    }

    /// Returns `true` when a WASAPI HRESULT signals endpoint invalidation or audio engine
    /// disconnect (e.g. Bluetooth headset disconnect or audio service restart), requiring the
    /// capture thread to exit cleanly so `AudioTapHub` can re-attach to the active endpoint.
    pub(crate) fn is_wasapi_device_invalidated(hr: HRESULT) -> bool {
        matches!(
            hr,
            AUDCLNT_E_DEVICE_INVALIDATED
                | AUDCLNT_E_SERVICE_NOT_RUNNING
                | AUDCLNT_E_RESOURCES_INVALIDATED
                | AUDCLNT_E_ENDPOINT_CREATE_FAILED
        )
    }

    pub fn start_audio_capture(
        device_key: Option<&str>,
        direction: AudioDirection,
        tx: broadcast::Sender<Arc<RawAudioChunk>>,
        stop: Arc<AtomicBool>,
    ) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
        let (device_id, native_id) = resolve_capture_endpoint(device_key, direction)?;
        let (ready_tx, ready_rx) =
            std::sync::mpsc::sync_channel::<Result<AudioCaptureInfo, S2Error>>(1);

        let join_handle = std::thread::Builder::new()
            .name("s2-wasapi-tap".into())
            .spawn(move || {
                // Declare `_com` FIRST so all COM interfaces drop before `CoUninitialize`.
                let _com = match ComGuard::init() {
                    Ok(guard) => guard,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };

                let (audio_client, capture_client, channels, sample_rate_hz, sample_format) =
                    match init_wasapi_capture_client(&native_id, direction) {
                        Ok(tuple) => tuple,
                        Err(err) => {
                            let _ = ready_tx.send(Err(err));
                            return;
                        }
                    };

                let info = AudioCaptureInfo {
                    device_id: device_id.clone(),
                    sample_rate_hz,
                    native_channels: channels,
                };
                if ready_tx.send(Ok(info)).is_err() {
                    // Caller disappeared before handshake completed.
                    let _ = unsafe { audio_client.Stop() };
                    return;
                }

                let channels_usize = usize::from(channels);
                let mut last_packet_at = Instant::now();

                'capture: while !stop.load(Ordering::Relaxed) {
                    let mut drained_any = false;

                    loop {
                        if stop.load(Ordering::Relaxed) {
                            break 'capture;
                        }

                        // SAFETY: `capture_client` is active under initialized COM.
                        let packet_frames = match unsafe { capture_client.GetNextPacketSize() } {
                            Ok(n) => n,
                            Err(err) => {
                                // `AUDCLNT_E_DEVICE_INVALIDATED` or any fatal WASAPI stream
                                // disconnect: exit cleanly and drop `tx` so `AudioTapHub` sees
                                // `gen_rx` closed while `!hub_stop` and re-attaches seamlessly.
                                let _ = is_wasapi_device_invalidated(err.code());
                                break 'capture;
                            }
                        };
                        if packet_frames == 0 {
                            break;
                        }

                        let mut data_ptr: *mut u8 = std::ptr::null_mut();
                        let mut num_frames_available: u32 = 0;
                        let mut flags: u32 = 0;
                        // SAFETY: Stack-allocated out pointers; `capture_client` is valid.
                        if let Err(err) = unsafe {
                            capture_client.GetBuffer(
                                &mut data_ptr,
                                &mut num_frames_available,
                                &mut flags,
                                None,
                                None,
                            )
                        } {
                            let _ = is_wasapi_device_invalidated(err.code());
                            break 'capture;
                        }

                        if num_frames_available == 0 {
                            // `AUDCLNT_S_BUFFER_EMPTY`: no locked buffer to release; yield to
                            // outer sleep so we never busy-spin on transient empty reads.
                            break;
                        }

                        let frames = num_frames_available as usize;
                        let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                            || data_ptr.is_null();
                        let samples = if is_silent {
                            decode_wasapi_buffer(&[], frames, channels_usize, sample_format, true)
                        } else {
                            let byte_len = frames
                                .saturating_mul(channels_usize)
                                .saturating_mul(sample_format.bytes_per_sample());
                            // SAFETY: `GetBuffer` guarantees `data_ptr` is readable for
                            // `frames * nBlockAlign >= byte_len` bytes until `ReleaseBuffer`.
                            let raw_bytes =
                                unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
                            decode_wasapi_buffer(
                                raw_bytes,
                                frames,
                                channels_usize,
                                sample_format,
                                false,
                            )
                        };

                        // SAFETY: Must release every non-empty buffer acquired by `GetBuffer`.
                        if let Err(err) =
                            unsafe { capture_client.ReleaseBuffer(num_frames_available) }
                        {
                            let _ = is_wasapi_device_invalidated(err.code());
                            break 'capture;
                        }

                        if !samples.is_empty() {
                            drained_any = true;
                            last_packet_at = Instant::now();
                            let _ = tx.send(Arc::new(RawAudioChunk {
                                device_id: device_id.clone(),
                                sample_rate_hz,
                                native_channels: channels,
                                samples,
                            }));
                        }
                    }

                    if !drained_any && last_packet_at.elapsed() >= LOOPBACK_SILENCE_THRESHOLD {
                        last_packet_at = Instant::now();
                        let _ = tx.send(Arc::new(RawAudioChunk {
                            device_id: device_id.clone(),
                            sample_rate_hz,
                            native_channels: channels,
                            samples: vec![0.0_f32; SILENCE_CHUNK_FRAMES * channels_usize],
                        }));
                    }

                    std::thread::sleep(CAPTURE_POLL_SLEEP);
                }

                // SAFETY: Cleanly halt the WASAPI client before dropping COM interfaces.
                let _ = unsafe { audio_client.Stop() };
            })
            .map_err(|e| S2Error::Adapter(format!("failed to spawn s2-wasapi-tap thread: {e}")))?;

        match ready_rx.recv() {
            Ok(Ok(info)) => Ok((info, join_handle)),
            Ok(Err(err)) => {
                let _ = join_handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = join_handle.join();
                Err(S2Error::Adapter(
                    "s2-wasapi-tap thread terminated before completing initialization".into(),
                ))
            }
        }
    }
}

// ============================================================================
// 2. system.appearance.* — Win32 Registry + SystemParametersInfoW + GDI
// ============================================================================

mod appearance {
    use super::*;

    const PERSONALIZE_SUBKEY: &str =
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
    const DESKTOP_SUBKEY: &str = "Control Panel\\Desktop";
    const COLORS_SUBKEY: &str = "Control Panel\\Colors";
    const DWM_SUBKEY: &str = "Software\\Microsoft\\Windows\\DWM";

    fn read_theme() -> String {
        match read_reg_u32(HKEY_CURRENT_USER, PERSONALIZE_SUBKEY, "AppsUseLightTheme") {
            Some(0) => "dark".into(),
            _ => "light".into(),
        }
    }

    pub(crate) fn wallpaper_style_to_fit(style: &str, tile: &str) -> &'static str {
        if tile.trim() == "1" {
            return "tile";
        }
        match style.trim() {
            "10" => "cover",
            "6" => "contain",
            "2" => "fill",
            "22" => "span",
            "0" => "center",
            _ => "cover",
        }
    }

    pub(crate) fn fit_to_wallpaper_style(fit: &str) -> Option<(&'static str, &'static str)> {
        match fit {
            "cover" => Some(("10", "0")),
            "contain" => Some(("6", "0")),
            "fill" => Some(("2", "0")),
            "tile" => Some(("0", "1")),
            "center" => Some(("0", "0")),
            "span" => Some(("22", "0")),
            _ => None,
        }
    }

    fn read_wallpaper() -> (String, String) {
        let mut buf = vec![0u16; 1024];
        // SAFETY: `buf` is a writable UTF-16 buffer of length `buf.len()`.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETDESKWALLPAPER,
                buf.len() as u32,
                Some(buf.as_mut_ptr().cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        let path = if ok.is_ok() {
            from_wide_slice(&buf)
        } else {
            read_reg_string(HKEY_CURRENT_USER, DESKTOP_SUBKEY, "Wallpaper").unwrap_or_default()
        };
        let style =
            read_reg_string(HKEY_CURRENT_USER, DESKTOP_SUBKEY, "WallpaperStyle").unwrap_or_default();
        let tile =
            read_reg_string(HKEY_CURRENT_USER, DESKTOP_SUBKEY, "TileWallpaper").unwrap_or_default();
        let fit = wallpaper_style_to_fit(&style, &tile).to_owned();
        (path, fit)
    }

    fn format_colorref(cr: u32) -> String {
        let r = cr & 0xFF;
        let g = (cr >> 8) & 0xFF;
        let b = (cr >> 16) & 0xFF;
        format!("#{r:02x}{g:02x}{b:02x}")
    }

    fn read_background_color() -> String {
        // SAFETY: `GetSysColor` is a pure read-only Win32 query.
        let cr = unsafe { GetSysColor(COLOR_DESKTOP) };
        format_colorref(cr)
    }

    fn read_foreground_color() -> String {
        if let Some(abgr) = read_reg_u32(HKEY_CURRENT_USER, DWM_SUBKEY, "AccentColor") {
            return format_colorref(abgr);
        }
        if let Some(argb) = read_reg_u32(HKEY_CURRENT_USER, DWM_SUBKEY, "ColorizationColor") {
            let r = (argb >> 16) & 0xFF;
            let g = (argb >> 8) & 0xFF;
            let b = argb & 0xFF;
            return format!("#{r:02x}{g:02x}{b:02x}");
        }
        // SAFETY: `GetSysColor` is a pure read-only Win32 query.
        let cr = unsafe { GetSysColor(COLOR_HIGHLIGHT) };
        format_colorref(cr)
    }

    /// Strips the Windows verbatim path prefix `\\?\` from drive paths so `SystemParametersInfoW`
    /// and Explorer accept the canonicalized path cleanly.
    fn clean_canonical_windows_path(path: &Path) -> String {
        let s = path.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            if let Some(unc) = stripped.strip_prefix(r"UNC\") {
                format!(r"\\{unc}")
            } else {
                stripped.to_owned()
            }
        } else {
            s.into_owned()
        }
    }

    pub fn get_appearance_subtree() -> Result<NamespaceReadReport, S2Error> {
        let theme = read_theme();
        let (bg_image, bg_fit) = read_wallpaper();
        let bg_color = read_background_color();
        let fg_color = read_foreground_color();

        let mut entries = BTreeMap::new();
        entries.insert("theme".into(), serde_json::json!(theme));
        entries.insert("background_image".into(), serde_json::json!(bg_image));
        entries.insert("background_fit".into(), serde_json::json!(bg_fit));
        entries.insert("background_color".into(), serde_json::json!(bg_color));
        entries.insert("foreground_color".into(), serde_json::json!(fg_color));

        Ok(NamespaceReadReport {
            namespace: "system.appearance".into(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Control,
            backend: APPEARANCE_BACKEND.into(),
            value: NamespaceValue::Subtree { entries },
        })
    }

    pub fn get_theme_report() -> Result<NamespaceReadReport, S2Error> {
        Ok(NamespaceReadReport {
            namespace: "system.appearance.theme".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend: APPEARANCE_BACKEND.into(),
            value: NamespaceValue::String {
                value: read_theme(),
            },
        })
    }

    pub fn get_wallpaper_report() -> Result<NamespaceReadReport, S2Error> {
        let (path, fit) = read_wallpaper();
        Ok(NamespaceReadReport {
            namespace: "system.appearance.background.image".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend: APPEARANCE_BACKEND.into(),
            value: NamespaceValue::Path {
                value: path,
                fit: Some(fit),
            },
        })
    }

    pub fn get_background_color_report() -> Result<NamespaceReadReport, S2Error> {
        Ok(NamespaceReadReport {
            namespace: "system.appearance.background.color".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend: APPEARANCE_BACKEND.into(),
            value: NamespaceValue::Color {
                value: read_background_color(),
            },
        })
    }

    pub fn get_foreground_color_report() -> Result<NamespaceReadReport, S2Error> {
        Ok(NamespaceReadReport {
            namespace: "system.appearance.foreground.color".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend: APPEARANCE_BACKEND.into(),
            value: NamespaceValue::Color {
                value: read_foreground_color(),
            },
        })
    }

    pub fn set_theme(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let t0 = Instant::now();
        let raw_val = args.first().ok_or_else(|| S2Error::Parse {
            message: "missing theme value for `system.appearance.theme`".into(),
            hint: "Valid values: `dark` | `light` | `toggle`.".into(),
        })?;
        let prev = read_theme();
        let target = match raw_val.trim().to_ascii_lowercase().as_str() {
            "dark" => "dark",
            "light" => "light",
            "toggle" => {
                if prev == "dark" {
                    "light"
                } else {
                    "dark"
                }
            }
            _ => {
                return Err(S2Error::Query {
                    domain: "system.appearance.theme".into(),
                    message: format!("invalid theme `{raw_val}`"),
                    hint: "Valid values for `system.appearance.theme`: dark | light | toggle"
                        .into(),
                });
            }
        };
        let dword: u32 = if target == "light" { 1 } else { 0 };

        if !dry_run {
            write_reg_u32(
                HKEY_CURRENT_USER,
                PERSONALIZE_SUBKEY,
                "AppsUseLightTheme",
                dword,
            )?;
            write_reg_u32(
                HKEY_CURRENT_USER,
                PERSONALIZE_SUBKEY,
                "SystemUsesLightTheme",
                dword,
            )?;
            broadcast_setting_change("ImmersiveColorSet");
        }

        Ok(NamespaceReceipt {
            namespace: "system.appearance.theme".into(),
            verb: "set".into(),
            dry_run,
            outcome: if dry_run { "planned_dry_run" } else { "applied" }.into(),
            backend: APPEARANCE_BACKEND.into(),
            elevation_required: false,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!(prev)),
            current: Some(serde_json::json!(target)),
            message: format!(
                "{} desktop theme -> `{target}`",
                if dry_run { "Dry-run plan: would set" } else { "Set" }
            ),
            native_action: Some(format!(
                "HKCU\\{PERSONALIZE_SUBKEY} AppsUseLightTheme={dword}, SystemUsesLightTheme={dword} + WM_SETTINGCHANGE(ImmersiveColorSet)"
            )),
            inspect_cmd: Some("s2 get system.appearance.theme".into()),
        })
    }

    pub fn set_wallpaper(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let t0 = Instant::now();
        let raw_path = args.first().ok_or_else(|| S2Error::Parse {
            message: "missing image path for `system.appearance.background.image`".into(),
            hint: "Example: `s2 set appearance.background.image wallpaper.jpg cover`".into(),
        })?;
        let fit = args
            .get(1)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_else(|| "cover".to_owned());
        let (style_str, tile_str) = fit_to_wallpaper_style(&fit).ok_or_else(|| S2Error::Query {
            domain: "system.appearance.background.image".into(),
            message: format!("invalid wallpaper fit mode `{fit}`"),
            hint: "Valid fit values: cover | contain | fill | tile | center | span".into(),
        })?;

        let canonical = std::fs::canonicalize(raw_path).map_err(|e| S2Error::Query {
            domain: "system.appearance.background.image".into(),
            message: format!("wallpaper file `{raw_path}` not found or inaccessible: {e}"),
            hint: "Provide an existing image file path (e.g. `.jpg`, `.png`, `.bmp`).".into(),
        })?;
        if !canonical.is_file() {
            return Err(S2Error::Query {
                domain: "system.appearance.background.image".into(),
                message: format!("wallpaper path `{raw_path}` is not a regular file"),
                hint: "Provide a path to an image file.".into(),
            });
        }
        let abs_path = clean_canonical_windows_path(&canonical);
        let (prev_path, prev_fit) = read_wallpaper();

        if !dry_run {
            write_reg_string(
                HKEY_CURRENT_USER,
                DESKTOP_SUBKEY,
                "WallpaperStyle",
                style_str,
            )?;
            write_reg_string(HKEY_CURRENT_USER, DESKTOP_SUBKEY, "TileWallpaper", tile_str)?;
            let wide_path = to_wide(&abs_path);
            // SAFETY: `wide_path` is NUL-terminated UTF-16 and lives across `SystemParametersInfoW`.
            unsafe {
                SystemParametersInfoW(
                    SPI_SETDESKWALLPAPER,
                    0,
                    Some(wide_path.as_ptr() as *mut c_void),
                    SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
                )
            }
            .map_err(|e| {
                S2Error::Adapter(format!(
                    "SystemParametersInfoW(SPI_SETDESKWALLPAPER) failed: {e}"
                ))
            })?;
        }

        Ok(NamespaceReceipt {
            namespace: "system.appearance.background.image".into(),
            verb: "set".into(),
            dry_run,
            outcome: if dry_run { "planned_dry_run" } else { "applied" }.into(),
            backend: APPEARANCE_BACKEND.into(),
            elevation_required: false,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!({ "value": prev_path, "fit": prev_fit })),
            current: Some(serde_json::json!({ "value": abs_path, "fit": fit })),
            message: format!(
                "{} wallpaper image -> `{abs_path}` (fit={fit})",
                if dry_run { "Dry-run plan: would set" } else { "Set" }
            ),
            native_action: Some(format!(
                "WallpaperStyle={style_str}, TileWallpaper={tile_str} + SystemParametersInfoW(SPI_SETDESKWALLPAPER, `{abs_path}`)"
            )),
            inspect_cmd: Some("s2 get system.appearance.background.image".into()),
        })
    }

    pub fn set_background_color(
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let t0 = Instant::now();
        let raw_color = args.first().ok_or_else(|| S2Error::Parse {
            message: "missing color value for `system.appearance.background.color`".into(),
            hint: "Example: `s2 set appearance.background.color 1e1e2e`".into(),
        })?;
        let hex = normalize_color_token(raw_color).map_err(|msg| S2Error::Query {
            domain: "system.appearance.background.color".into(),
            message: msg,
            hint: "Pass 6-digit hex (`ffffff`), 3-digit hex (`fff`), or CSS color name (`slate`)."
                .into(),
        })?;
        let (r, g, b) = parse_hex_rgb(&hex)?;
        let prev = read_background_color();
        let rgb_reg = format!("{r} {g} {b}");
        let colorref = COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16));

        if !dry_run {
            write_reg_string(HKEY_CURRENT_USER, COLORS_SUBKEY, "Background", &rgb_reg)?;
            let elem = [COLOR_DESKTOP.0];
            let colors = [colorref];
            // SAFETY: Both arrays have length 1 matching `celements = 1`.
            unsafe { SetSysColors(1, elem.as_ptr(), colors.as_ptr()) }
                .map_err(|e| S2Error::Adapter(format!("SetSysColors(COLOR_DESKTOP) failed: {e}")))?;
        }

        Ok(NamespaceReceipt {
            namespace: "system.appearance.background.color".into(),
            verb: "set".into(),
            dry_run,
            outcome: if dry_run { "planned_dry_run" } else { "applied" }.into(),
            backend: APPEARANCE_BACKEND.into(),
            elevation_required: false,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!(prev)),
            current: Some(serde_json::json!(hex)),
            message: format!(
                "{} desktop background color -> `{hex}`",
                if dry_run { "Dry-run plan: would set" } else { "Set" }
            ),
            native_action: Some(format!(
                "HKCU\\{COLORS_SUBKEY}\\Background=\"{rgb_reg}\" + SetSysColors(COLOR_DESKTOP, {hex})"
            )),
            inspect_cmd: Some("s2 get system.appearance.background.color".into()),
        })
    }

    pub fn set_foreground_color(
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let t0 = Instant::now();
        let raw_color = args.first().ok_or_else(|| S2Error::Parse {
            message: "missing color value for `system.appearance.foreground.color`".into(),
            hint: "Example: `s2 set appearance.foreground.color ffffff`".into(),
        })?;
        let hex = normalize_color_token(raw_color).map_err(|msg| S2Error::Query {
            domain: "system.appearance.foreground.color".into(),
            message: msg,
            hint: "Pass 6-digit hex (`ffffff`), 3-digit hex (`fff`), or CSS color name (`white`)."
                .into(),
        })?;
        let (r, g, b) = parse_hex_rgb(&hex)?;
        let prev = read_foreground_color();
        let abgr: u32 = 0xFF00_0000 | (u32::from(b) << 16) | (u32::from(g) << 8) | u32::from(r);

        if !dry_run {
            write_reg_u32(HKEY_CURRENT_USER, DWM_SUBKEY, "AccentColor", abgr)?;
            broadcast_setting_change("ImmersiveColorSet");
        }

        Ok(NamespaceReceipt {
            namespace: "system.appearance.foreground.color".into(),
            verb: "set".into(),
            dry_run,
            outcome: if dry_run { "planned_dry_run" } else { "applied" }.into(),
            backend: APPEARANCE_BACKEND.into(),
            elevation_required: false,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!(prev)),
            current: Some(serde_json::json!(hex)),
            message: format!(
                "{} desktop foreground/accent color -> `{hex}`",
                if dry_run { "Dry-run plan: would set" } else { "Set" }
            ),
            native_action: Some(format!(
                "HKCU\\{DWM_SUBKEY}\\AccentColor=0x{abgr:08X} + WM_SETTINGCHANGE(ImmersiveColorSet)"
            )),
            inspect_cmd: Some("s2 get system.appearance.foreground.color".into()),
        })
    }
}

// ============================================================================
// 3. system.clock.* — Win32 Time + Dynamic Timezone + w32tm
// ============================================================================

mod clock {
    use super::*;

    fn read_utc_rfc3339() -> String {
        // SAFETY: `GetSystemTime` is a pure read-only Win32 call.
        let st = unsafe { GetSystemTime() };
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        )
    }

    fn format_utc_offset(bias_minutes: i32) -> String {
        // Win32 defines `UTC = local + bias`, so RFC-3339 offset is `-bias`.
        let offset_min = -bias_minutes;
        let sign = if offset_min >= 0 { '+' } else { '-' };
        let abs = offset_min.unsigned_abs();
        let hours = abs / 60;
        let mins = abs % 60;
        format!("{sign}{hours:02}:{mins:02}")
    }

    fn read_local_rfc3339() -> String {
        // SAFETY: `GetLocalTime` and `GetTimeZoneInformation` are read-only Win32 calls.
        let lt = unsafe { GetLocalTime() };
        let mut tzi = TIME_ZONE_INFORMATION::default();
        let tz_id = unsafe { GetTimeZoneInformation(&mut tzi) };
        let extra_bias = match tz_id {
            1 => tzi.StandardBias,
            2 => tzi.DaylightBias,
            _ => 0,
        };
        let total_bias = tzi.Bias.saturating_add(extra_bias);
        let offset = format_utc_offset(total_bias);
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{offset}",
            lt.wYear, lt.wMonth, lt.wDay, lt.wHour, lt.wMinute, lt.wSecond
        )
    }

    fn read_timezone_name() -> String {
        let mut dtzi = DYNAMIC_TIME_ZONE_INFORMATION::default();
        // SAFETY: `dtzi` is zero-initialized and owned on the stack.
        let _ = unsafe { GetDynamicTimeZoneInformation(&mut dtzi) };
        let key_name = from_wide_slice(&dtzi.TimeZoneKeyName);
        if !key_name.trim().is_empty() {
            return key_name;
        }
        from_wide_slice(&dtzi.StandardName)
    }

    /// Parses `w32tm /query /status` output into `(ntp_synced, ntp_server)`.
    pub(crate) fn parse_w32tm_status(output: &str, success: bool) -> (bool, String) {
        if !success {
            return (false, String::new());
        }
        let mut source = String::new();
        let mut stratum: Option<u32> = None;
        let mut leap_unsynced = false;

        for line in output.lines() {
            let trimmed = line.trim();
            let Some((key, val)) = trimmed.split_once(':') else {
                continue;
            };
            let key_low = key.trim().to_ascii_lowercase();
            let val_trimmed = val.trim();
            if key_low == "source" {
                // Strip trailing `,0x9` peer flags if present.
                let cleaned = val_trimmed
                    .split(',')
                    .next()
                    .unwrap_or(val_trimmed)
                    .trim();
                source = cleaned.to_owned();
            } else if key_low == "stratum" {
                stratum = val_trimmed
                    .split_whitespace()
                    .next()
                    .and_then(|tok| tok.parse::<u32>().ok());
            } else if key_low == "leap indicator"
                && (val_trimmed.starts_with('3')
                    || val_trimmed.to_ascii_lowercase().contains("not synchronized"))
            {
                leap_unsynced = true;
            }
        }

        let src_low = source.to_ascii_lowercase();
        let is_local_unsynced = source.is_empty()
            || src_low.contains("local cmos")
            || src_low.contains("free-running");
        let stratum_ok = stratum.is_none_or(|s| (1..=15).contains(&s));
        let synced = !is_local_unsynced && !leap_unsynced && stratum_ok;
        (synced, source)
    }

    fn query_ntp_status() -> (bool, String) {
        let Ok(out) = Command::new("w32tm").args(["/query", "/status"]).output() else {
            return (false, String::new());
        };
        let text = String::from_utf8_lossy(&out.stdout);
        parse_w32tm_status(&text, out.status.success())
    }

    pub fn get_clock_subtree() -> Result<NamespaceReadReport, S2Error> {
        let utc = read_utc_rfc3339();
        let local = read_local_rfc3339();
        let timezone = read_timezone_name();
        let (ntp_synced, ntp_server) = query_ntp_status();

        let mut entries = BTreeMap::new();
        entries.insert("utc".into(), serde_json::json!(utc));
        entries.insert("local".into(), serde_json::json!(local));
        entries.insert("timezone".into(), serde_json::json!(timezone));
        entries.insert("ntp_synced".into(), serde_json::json!(ntp_synced));
        entries.insert("ntp_server".into(), serde_json::json!(ntp_server));

        Ok(NamespaceReadReport {
            namespace: "system.clock".into(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend: CLOCK_BACKEND.into(),
            value: NamespaceValue::Subtree { entries },
        })
    }

    pub fn get_utc_report() -> Result<NamespaceReadReport, S2Error> {
        Ok(NamespaceReadReport {
            namespace: "system.clock.utc".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend: CLOCK_BACKEND.into(),
            value: NamespaceValue::DateTime {
                value: read_utc_rfc3339(),
            },
        })
    }

    pub fn get_local_report() -> Result<NamespaceReadReport, S2Error> {
        Ok(NamespaceReadReport {
            namespace: "system.clock.local".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend: CLOCK_BACKEND.into(),
            value: NamespaceValue::DateTime {
                value: read_local_rfc3339(),
            },
        })
    }

    pub fn get_timezone_report() -> Result<NamespaceReadReport, S2Error> {
        Ok(NamespaceReadReport {
            namespace: "system.clock.timezone".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Privileged,
            backend: CLOCK_BACKEND.into(),
            value: NamespaceValue::String {
                value: read_timezone_name(),
            },
        })
    }

    pub fn get_ntp_synced_report() -> Result<NamespaceReadReport, S2Error> {
        let (synced, _) = query_ntp_status();
        Ok(NamespaceReadReport {
            namespace: "system.clock.ntp.synced".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend: CLOCK_BACKEND.into(),
            value: NamespaceValue::Bool { value: synced },
        })
    }

    pub fn get_ntp_server_report() -> Result<NamespaceReadReport, S2Error> {
        let (_, server) = query_ntp_status();
        Ok(NamespaceReadReport {
            namespace: "system.clock.ntp.server".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend: CLOCK_BACKEND.into(),
            value: NamespaceValue::String { value: server },
        })
    }

    pub fn set_timezone(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let t0 = Instant::now();
        let tz = args
            .first()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| S2Error::Parse {
                message: "missing timezone identifier for `system.clock.timezone`".into(),
                hint: "Example: `s2 set clock.timezone \"UTC\" --dry-run` (use Windows TZ key name from `tzutil /l`)".into(),
            })?;
        let prev = read_timezone_name();
        let elevated = is_process_token_elevated();
        let native_action = format!("tzutil /s \"{tz}\"");

        if dry_run {
            return Ok(NamespaceReceipt {
                namespace: "system.clock.timezone".into(),
                verb: "set".into(),
                dry_run: true,
                outcome: "planned_dry_run".into(),
                backend: CLOCK_BACKEND.into(),
                elevation_required: true,
                elapsed_ms: elapsed_ms(t0),
                previous: Some(serde_json::json!(prev)),
                current: Some(serde_json::json!(tz)),
                message: format!(
                    "Dry-run plan: would set host timezone -> `{tz}` ({})",
                    if elevated {
                        "authorized under elevated token"
                    } else {
                        "requires administrator elevation"
                    }
                ),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.clock.timezone".into()),
            });
        }

        if !elevated {
            return Ok(NamespaceReceipt {
                namespace: "system.clock.timezone".into(),
                verb: "set".into(),
                dry_run: false,
                outcome: "elevation_required".into(),
                backend: CLOCK_BACKEND.into(),
                elevation_required: true,
                elapsed_ms: elapsed_ms(t0),
                previous: Some(serde_json::json!(prev)),
                current: Some(serde_json::json!(prev)),
                message: "Setting Windows host timezone requires an elevated administrator token."
                    .into(),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.clock.timezone".into()),
            });
        }

        let output = Command::new("tzutil")
            .args(["/s", tz])
            .output()
            .map_err(|e| S2Error::Adapter(format!("failed to invoke `tzutil /s`: {e}")))?;
        if !output.status.success() {
            let detail = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout).trim(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
            return Err(S2Error::Adapter(format!(
                "tzutil /s \"{tz}\" failed (exit {:?}): {detail}",
                output.status.code()
            )));
        }

        let current = read_timezone_name();
        Ok(NamespaceReceipt {
            namespace: "system.clock.timezone".into(),
            verb: "set".into(),
            dry_run: false,
            outcome: "applied".into(),
            backend: CLOCK_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!(prev)),
            current: Some(serde_json::json!(current)),
            message: format!("Set host timezone -> `{current}`"),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.clock.timezone".into()),
        })
    }

    pub fn run_clock_sync(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let t0 = Instant::now();
        let server = args
            .first()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());

        if let Some(srv) = server
            && srv.chars().any(|c| {
                c.is_whitespace() || matches!(c, '&' | '|' | ';' | '>' | '<' | '"' | '\'' | '`')
            })
        {
            return Err(S2Error::Query {
                domain: "system.clock.sync".into(),
                message: format!("invalid NTP server token `{srv}`"),
                hint: "Provide a clean hostname or IP address (e.g. `time.windows.com`).".into(),
            });
        }

        let (prev_synced, prev_server) = query_ntp_status();
        let elevated = is_process_token_elevated();
        let native_action = match server {
            Some(srv) => format!(
                "w32tm /config /manualpeerlist:{srv} /syncfromflags:manual /update && w32tm /resync"
            ),
            None => "w32tm /resync".to_owned(),
        };

        if dry_run {
            let planned_server = server.unwrap_or(&prev_server);
            return Ok(NamespaceReceipt {
                namespace: "system.clock.sync".into(),
                verb: "run".into(),
                dry_run: true,
                outcome: "planned_dry_run".into(),
                backend: CLOCK_BACKEND.into(),
                elevation_required: true,
                elapsed_ms: elapsed_ms(t0),
                previous: Some(serde_json::json!({
                    "ntp_synced": prev_synced,
                    "ntp_server": prev_server
                })),
                current: Some(serde_json::json!({
                    "ntp_synced": true,
                    "ntp_server": planned_server
                })),
                message: format!(
                    "Dry-run plan: would synchronize Windows clock{} ({})",
                    server
                        .map(|s| format!(" against `{s}`"))
                        .unwrap_or_default(),
                    if elevated {
                        "authorized under elevated token"
                    } else {
                        "requires administrator elevation"
                    }
                ),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.clock".into()),
            });
        }

        if !elevated {
            return Ok(NamespaceReceipt {
                namespace: "system.clock.sync".into(),
                verb: "run".into(),
                dry_run: false,
                outcome: "elevation_required".into(),
                backend: CLOCK_BACKEND.into(),
                elevation_required: true,
                elapsed_ms: elapsed_ms(t0),
                previous: Some(serde_json::json!({
                    "ntp_synced": prev_synced,
                    "ntp_server": prev_server
                })),
                current: Some(serde_json::json!({
                    "ntp_synced": prev_synced,
                    "ntp_server": prev_server
                })),
                message:
                    "Synchronizing Windows Time (`w32tm`) requires an elevated administrator token."
                        .into(),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.clock".into()),
            });
        }

        if let Some(srv) = server {
            let peer_arg = format!("/manualpeerlist:{srv}");
            let cfg = Command::new("w32tm")
                .args(["/config", &peer_arg, "/syncfromflags:manual", "/update"])
                .output()
                .map_err(|e| S2Error::Adapter(format!("failed to invoke `w32tm /config`: {e}")))?;
            if !cfg.status.success() {
                let detail = format!(
                    "{} {}",
                    String::from_utf8_lossy(&cfg.stdout).trim(),
                    String::from_utf8_lossy(&cfg.stderr).trim()
                );
                return Err(S2Error::Adapter(format!(
                    "w32tm /config failed: {}",
                    detail.trim()
                )));
            }
        }

        let resync = Command::new("w32tm")
            .args(["/resync"])
            .output()
            .map_err(|e| S2Error::Adapter(format!("failed to invoke `w32tm /resync`: {e}")))?;
        if !resync.status.success() {
            let detail = format!(
                "{} {}",
                String::from_utf8_lossy(&resync.stdout).trim(),
                String::from_utf8_lossy(&resync.stderr).trim()
            );
            return Err(S2Error::Adapter(format!(
                "w32tm /resync failed: {}",
                detail.trim()
            )));
        }

        let (cur_synced, cur_server) = query_ntp_status();
        Ok(NamespaceReceipt {
            namespace: "system.clock.sync".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "applied".into(),
            backend: CLOCK_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!({
                "ntp_synced": prev_synced,
                "ntp_server": prev_server
            })),
            current: Some(serde_json::json!({
                "ntp_synced": cur_synced,
                "ntp_server": cur_server
            })),
            message: format!(
                "Synchronized Windows clock via `w32tm`{}",
                server
                    .map(|s| format!(" against `{s}`"))
                    .unwrap_or_default()
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.clock".into()),
        })
    }
}

// ============================================================================
// 4. system.clipboard.* — Pure Win32 Clipboard API (MIME-Agnostic Northbound)
// ============================================================================

mod clipboard {
    use super::*;

    const CF_UNICODETEXT_U32: u32 = CF_UNICODETEXT.0 as u32;
    const CF_DIB_U32: u32 = CF_DIB.0 as u32;
    const CF_DIBV5_U32: u32 = CF_DIBV5.0 as u32;
    const CF_HDROP_U32: u32 = CF_HDROP.0 as u32;

    /// RAII Win32 clipboard lock guard ensuring `CloseClipboard` always runs.
    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open() -> Result<Self, S2Error> {
            for attempt in 0..5 {
                // SAFETY: Passing `None` associates the open clipboard with the current task.
                if unsafe { OpenClipboard(Some(HWND::default())) }.is_ok() {
                    return Ok(Self);
                }
                if attempt < 4 {
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
            Err(S2Error::Adapter(
                "failed to open Win32 clipboard after 5 attempts (locked by another process)".into(),
            ))
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Paired 1-to-1 with a successful `OpenClipboard`.
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    /// RAII guard for `GlobalLock` / `GlobalUnlock`.
    struct GlobalLockGuard {
        hglobal: HGLOBAL,
        ptr: *mut c_void,
    }

    impl GlobalLockGuard {
        fn lock(hglobal: HGLOBAL) -> Result<Self, S2Error> {
            // SAFETY: Caller supplies a valid Win32 `HGLOBAL`.
            let ptr = unsafe { GlobalLock(hglobal) };
            if ptr.is_null() {
                return Err(S2Error::Adapter("GlobalLock returned null".into()));
            }
            Ok(Self { hglobal, ptr })
        }

        fn as_bytes(&self) -> &[u8] {
            // SAFETY: `self.hglobal` is locked; `GlobalSize` returns the allocated byte size.
            let size = unsafe { GlobalSize(self.hglobal) };
            if size == 0 {
                return &[];
            }
            // SAFETY: `self.ptr` is non-null and valid for `size` bytes while locked.
            unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), size) }
        }
    }

    impl Drop for GlobalLockGuard {
        fn drop(&mut self) {
            // SAFETY: Paired 1-to-1 with `GlobalLock`.
            unsafe {
                let _ = GlobalUnlock(self.hglobal);
            }
        }
    }

    fn register_format(name: &str) -> Result<u32, S2Error> {
        let wide = to_wide(name);
        // SAFETY: `wide` is NUL-terminated UTF-16.
        let id = unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) };
        if id == 0 {
            return Err(S2Error::Adapter(format!(
                "RegisterClipboardFormatW(`{name}`) failed"
            )));
        }
        Ok(id)
    }

    fn format_name(format: u32) -> Option<String> {
        let mut buf = [0u16; 256];
        // SAFETY: `buf` is a writable UTF-16 buffer.
        let len = unsafe { GetClipboardFormatNameW(format, &mut buf) };
        if len <= 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }

    fn format_available(format: u32) -> bool {
        // SAFETY: `IsClipboardFormatAvailable` is a pure read-only Win32 query.
        unsafe { IsClipboardFormatAvailable(format) }.is_ok()
    }

    pub(crate) fn normalize_mime(raw: &str) -> String {
        let base = raw.split(';').next().unwrap_or(raw).trim().to_ascii_lowercase();
        if base.is_empty() {
            "text/plain".into()
        } else {
            base
        }
    }

    fn mime_kind(mime: &str) -> &'static str {
        if mime == "text/uri-list" {
            "files"
        } else if mime.starts_with("text/") {
            "text"
        } else if mime.starts_with("image/") {
            "image"
        } else {
            "binary"
        }
    }

    fn looks_like_mime(name: &str) -> bool {
        let Some((lhs, rhs)) = name.split_once('/') else {
            return false;
        };
        !lhs.is_empty()
            && !rhs.is_empty()
            && !rhs.contains('/')
            && !name.chars().any(char::is_whitespace)
            && lhs
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.'))
    }

    fn classify_win32_format(format: u32) -> Option<(String, &'static str)> {
        match format {
            CF_UNICODETEXT_U32 => Some(("text/plain".into(), "text")),
            CF_DIB_U32 | CF_DIBV5_U32 => Some(("image/bmp".into(), "image")),
            CF_HDROP_U32 => Some(("text/uri-list".into(), "files")),
            other => {
                let name = format_name(other)?;
                let trimmed = name.trim();
                if trimmed.eq_ignore_ascii_case("HTML Format") {
                    Some(("text/html".into(), "text"))
                } else if trimmed.eq_ignore_ascii_case("PNG") {
                    Some(("image/png".into(), "image"))
                } else if trimmed.eq_ignore_ascii_case("image/jpeg")
                    || trimmed.eq_ignore_ascii_case("JFIF")
                {
                    Some(("image/jpeg".into(), "image"))
                } else if trimmed.eq_ignore_ascii_case("image/bmp") {
                    Some(("image/bmp".into(), "image"))
                } else if looks_like_mime(trimmed) {
                    let norm = normalize_mime(trimmed);
                    let kind = mime_kind(&norm);
                    Some((norm, kind))
                } else {
                    None
                }
            }
        }
    }

    /// Strips the Windows `CF_HTML` header envelope, returning the inner HTML fragment or document.
    pub(crate) fn strip_cf_html(raw: &[u8]) -> String {
        let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
        let text = String::from_utf8_lossy(trimmed);

        let parse_offset = |label: &str| -> Option<usize> {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix(label) {
                    return rest.trim().parse::<usize>().ok();
                }
            }
            None
        };

        if let (Some(sf), Some(ef)) = (parse_offset("StartFragment:"), parse_offset("EndFragment:"))
            && sf <= ef
            && ef <= trimmed.len()
        {
            return String::from_utf8_lossy(&trimmed[sf..ef]).into_owned();
        }
        if let (Some(sh), Some(eh)) = (parse_offset("StartHTML:"), parse_offset("EndHTML:"))
            && sh <= eh
            && eh <= trimmed.len()
        {
            return String::from_utf8_lossy(&trimmed[sh..eh]).into_owned();
        }
        if let Some(start) = text.find("<!--StartFragment-->") {
            let after = &text[start + "<!--StartFragment-->".len()..];
            if let Some(end) = after.find("<!--EndFragment-->") {
                return after[..end].to_owned();
            }
        }
        text.into_owned()
    }

    /// Wraps an HTML snippet in a valid Windows `CF_HTML` (`Version:0.9`) clipboard envelope
    /// with exact byte offsets and trailing NUL byte.
    pub(crate) fn wrap_cf_html(html: &str) -> Vec<u8> {
        const HEADER_TEMPLATE: &str = "Version:0.9\r\n\
StartHTML:0000000000\r\n\
EndHTML:0000000000\r\n\
StartFragment:0000000000\r\n\
EndFragment:0000000000\r\n";
        const PREFIX: &str = "<html>\r\n<body>\r\n<!--StartFragment-->";
        const SUFFIX: &str = "<!--EndFragment-->\r\n</body>\r\n</html>\r\n";

        let header_len = HEADER_TEMPLATE.len();
        let start_html = header_len;
        let start_fragment = start_html + PREFIX.len();
        let end_fragment = start_fragment + html.len();
        let end_html = end_fragment + SUFFIX.len();

        let header = format!(
            "Version:0.9\r\n\
StartHTML:{start_html:010}\r\n\
EndHTML:{end_html:010}\r\n\
StartFragment:{start_fragment:010}\r\n\
EndFragment:{end_fragment:010}\r\n"
        );
        debug_assert_eq!(header.len(), header_len);

        let mut out = Vec::with_capacity(end_html + 1);
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(PREFIX.as_bytes());
        out.extend_from_slice(html.as_bytes());
        out.extend_from_slice(SUFFIX.as_bytes());
        out.push(0);
        out
    }

    /// Prepends a valid 14-byte `BITMAPFILEHEADER` to raw `CF_DIB` / `CF_DIBV5` bytes so the
    /// resulting buffer is a standard `.bmp` file.
    pub(crate) fn wrap_dib_as_bmp(dib: &[u8]) -> Vec<u8> {
        if dib.len() >= 2 && &dib[0..2] == b"BM" {
            return dib.to_vec();
        }
        let header_size = 14usize;
        let bf_size = (header_size + dib.len()).min(u32::MAX as usize) as u32;

        let bf_off_bits: u32 = if dib.len() >= 40 {
            let bi_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]);
            let bi_bit_count = u16::from_le_bytes([dib[14], dib[15]]);
            let bi_compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
            let bi_clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]);
            let palette_bytes = if bi_clr_used > 0 {
                bi_clr_used.saturating_mul(4)
            } else if bi_bit_count <= 8 && bi_bit_count > 0 {
                (1u32 << bi_bit_count).saturating_mul(4)
            } else if bi_size == 40 && bi_compression == 3 {
                // BI_BITFIELDS on BITMAPINFOHEADER appends 3 DWORD color masks
                12
            } else {
                0
            };
            (header_size as u32)
                .saturating_add(bi_size)
                .saturating_add(palette_bytes)
                .min(bf_size)
        } else {
            (header_size as u32).min(bf_size)
        };

        let mut bmp = Vec::with_capacity(header_size + dib.len());
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&bf_size.to_le_bytes());
        bmp.extend_from_slice(&0u16.to_le_bytes());
        bmp.extend_from_slice(&0u16.to_le_bytes());
        bmp.extend_from_slice(&bf_off_bits.to_le_bytes());
        bmp.extend_from_slice(dib);
        bmp
    }

    /// Strips the 14-byte `BITMAPFILEHEADER` from a `.bmp` file to obtain `CF_DIB` payload bytes.
    pub(crate) fn strip_bmp_file_header(data: &[u8]) -> &[u8] {
        if data.len() > 14 && &data[0..2] == b"BM" {
            &data[14..]
        } else {
            data
        }
    }

    pub(crate) fn path_to_file_uri(path: &str) -> String {
        let normalized = path.replace('\\', "/");
        let mut encoded = String::with_capacity(normalized.len() + 8);
        if normalized.starts_with("//") {
            encoded.push_str("file:");
        } else if normalized.starts_with('/') {
            encoded.push_str("file://");
        } else {
            encoded.push_str("file:///");
        }
        for b in normalized.bytes() {
            match b {
                b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'_'
                | b'.'
                | b'~'
                | b'/'
                | b':' => encoded.push(b as char),
                _ => {
                    encoded.push('%');
                    encoded.push_str(&format!("{b:02X}"));
                }
            }
        }
        encoded
    }

    pub(crate) fn file_uri_to_path(line: &str) -> String {
        let trimmed = line.trim();
        let rest = if let Some(s) = trimmed.strip_prefix("file:///") {
            s
        } else if let Some(s) = trimmed.strip_prefix("file://") {
            s
        } else {
            return trimmed.to_owned();
        };

        // Percent-decode UTF-8 bytes
        let bytes = rest.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%'
                && i + 2 < bytes.len()
                && let (Ok(hi), Ok(lo)) = (
                    u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 2]).unwrap_or(""), 16),
                    u8::from_str_radix(std::str::from_utf8(&bytes[i + 2..i + 3]).unwrap_or(""), 16),
                )
            {
                decoded.push((hi << 4) | lo);
                i += 3;
                continue;
            }
            decoded.push(bytes[i]);
            i += 1;
        }
        String::from_utf8_lossy(&decoded).replace('/', "\\")
    }

    fn read_raw_format(format: u32) -> Result<Vec<u8>, S2Error> {
        // SAFETY: Clipboard is open via `ClipboardGuard`.
        let handle = unsafe { GetClipboardData(format) }
            .map_err(|e| S2Error::Adapter(format!("GetClipboardData({format}) failed: {e}")))?;
        let hglobal = HGLOBAL(handle.0);
        let guard = GlobalLockGuard::lock(hglobal)?;
        Ok(guard.as_bytes().to_vec())
    }

    fn read_unicode_text() -> Result<String, S2Error> {
        let bytes = read_raw_format(CF_UNICODETEXT_U32)?;
        let wide: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_ne_bytes(c))
            .collect();
        Ok(from_wide_slice(&wide))
    }

    fn read_hdrop_uris() -> Result<String, S2Error> {
        // SAFETY: Clipboard is open via `ClipboardGuard`; `CF_HDROP` returns an `HDROP` handle.
        let handle = unsafe { GetClipboardData(CF_HDROP_U32) }
            .map_err(|e| S2Error::Adapter(format!("GetClipboardData(CF_HDROP) failed: {e}")))?;
        let hdrop = HDROP(handle.0);
        // SAFETY: `hdrop` is valid while clipboard remains open.
        let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
        let mut lines = Vec::with_capacity(count as usize);
        for i in 0..count {
            // SAFETY: Querying length of path `i`.
            let len = unsafe { DragQueryFileW(hdrop, i, None) };
            let mut buf = vec![0u16; len as usize + 1];
            // SAFETY: `buf` has length `len + 1`.
            let written = unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) };
            if written > 0 {
                let path = from_wide_slice(&buf[..written as usize]);
                lines.push(path_to_file_uri(&path));
            }
        }
        Ok(lines.join("\r\n"))
    }

    fn read_format_payload(format: u32, mime: &str) -> Result<Vec<u8>, S2Error> {
        match format {
            CF_UNICODETEXT_U32 => Ok(read_unicode_text()?.into_bytes()),
            CF_DIB_U32 | CF_DIBV5_U32 => {
                let dib = read_raw_format(format)?;
                Ok(wrap_dib_as_bmp(&dib))
            }
            CF_HDROP_U32 => Ok(read_hdrop_uris()?.into_bytes()),
            _ if mime == "text/html" => {
                let raw = read_raw_format(format)?;
                Ok(strip_cf_html(&raw).into_bytes())
            }
            _ => read_raw_format(format),
        }
    }

    fn write_hglobal_format(format: u32, bytes: &[u8]) -> Result<(), S2Error> {
        // SAFETY: Allocate moveable global memory of `bytes.len().max(1)` bytes.
        let alloc_size = bytes.len().max(1);
        let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, alloc_size) }
            .map_err(|e| S2Error::Adapter(format!("GlobalAlloc({alloc_size}) failed: {e}")))?;
        {
            let lock = match GlobalLockGuard::lock(hglobal) {
                Ok(g) => g,
                Err(e) => {
                    // SAFETY: `SetClipboardData` was not called yet; we still own `hglobal`.
                    unsafe {
                        let _ = GlobalFree(Some(hglobal));
                    }
                    return Err(e);
                }
            };
            if !bytes.is_empty() {
                // SAFETY: `lock.ptr` points to `alloc_size >= bytes.len()` writable bytes.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), lock.ptr.cast::<u8>(), bytes.len());
                }
            }
        }
        // SAFETY: Clipboard is open and `hglobal` is unlocked. On success, Windows owns `hglobal`.
        if let Err(e) = unsafe { SetClipboardData(format, Some(HANDLE(hglobal.0))) } {
            // SAFETY: On failure, caller retains ownership of `hglobal` and must free it.
            unsafe {
                let _ = GlobalFree(Some(hglobal));
            }
            return Err(S2Error::Adapter(format!(
                "SetClipboardData({format}) failed: {e}"
            )));
        }
        Ok(())
    }

    fn write_unicode_text(text: &str) -> Result<(), S2Error> {
        let wide = to_wide(text);
        // SAFETY: `wide` is a valid `u16` slice; viewing it as raw bytes is safe.
        let bytes =
            unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };
        write_hglobal_format(CF_UNICODETEXT_U32, bytes)
    }

    fn write_hdrop(uri_list: &str) -> Result<(), S2Error> {
        let paths: Vec<String> = uri_list
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(file_uri_to_path)
            .collect();
        if paths.is_empty() {
            return Err(S2Error::Query {
                domain: "system.clipboard".into(),
                message: "empty file path list for `text/uri-list`".into(),
                hint: "Provide one or more file paths or `file:///` URIs.".into(),
            });
        }

        let drop_files = DROPFILES {
            pFiles: std::mem::size_of::<DROPFILES>() as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: BOOL(0),
            fWide: BOOL(1),
        };
        let mut buf = Vec::new();
        // SAFETY: `DROPFILES` is a plain-old-data C struct with no padding invariants violated on byte read.
        let hdr_bytes = unsafe {
            std::slice::from_raw_parts(
                (&drop_files as *const DROPFILES).cast::<u8>(),
                std::mem::size_of::<DROPFILES>(),
            )
        };
        buf.extend_from_slice(hdr_bytes);
        for p in &paths {
            for u in p.encode_utf16() {
                buf.extend_from_slice(&u.to_ne_bytes());
            }
            buf.extend_from_slice(&0u16.to_ne_bytes());
        }
        // Final double-NUL terminator
        buf.extend_from_slice(&0u16.to_ne_bytes());

        write_hglobal_format(CF_HDROP_U32, &buf)
    }

    fn enumerate_active_formats() -> Vec<(u32, String, &'static str)> {
        let mut result = Vec::new();
        let mut fmt = 0u32;
        loop {
            // SAFETY: Clipboard is open via `ClipboardGuard`.
            fmt = unsafe { EnumClipboardFormats(fmt) };
            if fmt == 0 {
                break;
            }
            if let Some((mime, kind)) = classify_win32_format(fmt) {
                result.push((fmt, mime, kind));
            }
        }
        result
    }

    pub fn collect_clipboard_mimes() -> Result<Vec<ClipboardMimeEntry>, S2Error> {
        let _clip = ClipboardGuard::open()?;
        let active = enumerate_active_formats();
        let mut entries: Vec<ClipboardMimeEntry> = Vec::new();
        let mut seen_idx: HashMap<String, usize> = HashMap::new();

        for (fmt, mime, kind) in active {
            let bytes = read_format_payload(fmt, &mime)
                .map(|v| v.len() as u64)
                .unwrap_or(0);
            if let Some(&idx) = seen_idx.get(&mime) {
                if bytes > entries[idx].bytes {
                    entries[idx].bytes = bytes;
                }
            } else {
                seen_idx.insert(mime.clone(), entries.len());
                entries.push(ClipboardMimeEntry {
                    mime,
                    kind: kind.to_owned(),
                    bytes,
                });
            }
        }
        Ok(entries)
    }

    pub fn get_clipboard_mime_report() -> Result<NamespaceReadReport, S2Error> {
        let entries = collect_clipboard_mimes()?;
        Ok(NamespaceReadReport {
            namespace: "system.clipboard.mime".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            backend: CLIPBOARD_BACKEND.into(),
            value: NamespaceValue::MimeList { entries },
        })
    }

    fn pick_format_for_mime(active: &[(u32, String, &'static str)], target_mime: &str) -> Option<u32> {
        // Prefer registered `"image/bmp"` / `CF_DIB` over `CF_DIBV5`, `"image/jpeg"` over `"JFIF"`.
        let mut fallback = None;
        for &(fmt, ref mime, _) in active {
            if mime == target_mime {
                if target_mime == "image/bmp" && fmt == CF_DIB_U32 {
                    return Some(fmt);
                }
                if target_mime == "image/jpeg"
                    && format_name(fmt).is_some_and(|n| n.eq_ignore_ascii_case("image/jpeg"))
                {
                    return Some(fmt);
                }
                if fallback.is_none() {
                    fallback = Some(fmt);
                }
            }
        }
        fallback
    }

    pub fn get_clipboard_report(mime_hint: Option<&str>) -> Result<NamespaceReadReport, S2Error> {
        let _clip = ClipboardGuard::open()?;
        let active = enumerate_active_formats();

        let selected: Option<(u32, String)> = if let Some(hint) = mime_hint {
            let norm = normalize_mime(hint);
            if let Some(fmt) = pick_format_for_mime(&active, &norm) {
                Some((fmt, norm))
            } else {
                // Also try matching an unregistered or exact-name registered format directly.
                let reg = register_format(&norm).ok();
                if let Some(fmt) = reg
                    && format_available(fmt)
                {
                    Some((fmt, norm))
                } else {
                    return Err(S2Error::NotFound {
                        domain: "system.clipboard.mime".into(),
                        id: hint.to_owned(),
                    });
                }
            }
        } else {
            // Priority order: image/png > image/jpeg > image/bmp > text/uri-list > text/plain > text/html > any
            const PRIORITY: &[&str] = &[
                "image/png",
                "image/jpeg",
                "image/bmp",
                "text/uri-list",
                "text/plain",
                "text/html",
            ];
            let mut chosen = None;
            for &pref in PRIORITY {
                if let Some(fmt) = pick_format_for_mime(&active, pref) {
                    chosen = Some((fmt, pref.to_owned()));
                    break;
                }
            }
            if chosen.is_none() {
                chosen = active.first().map(|(fmt, mime, _)| (*fmt, mime.clone()));
            }
            chosen
        };

        let Some((fmt, mime)) = selected else {
            return Ok(NamespaceReadReport {
                namespace: "system.clipboard".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Secret,
                backend: CLIPBOARD_BACKEND.into(),
                value: NamespaceValue::Null,
            });
        };

        let raw_bytes = read_format_payload(fmt, &mime)?;
        let byte_len = raw_bytes.len() as u64;
        let is_text = mime.starts_with("text/");
        let (text, preview) = if is_text {
            let decoded = String::from_utf8_lossy(&raw_bytes).into_owned();
            let preview = if decoded.chars().count() > 120 {
                let mut p: String = decoded.chars().take(120).collect();
                p.push_str("...");
                p
            } else {
                decoded.clone()
            };
            (Some(decoded), preview)
        } else {
            (None, format!("<{mime}, {byte_len} bytes>"))
        };

        Ok(NamespaceReadReport {
            namespace: "system.clipboard".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Secret,
            backend: CLIPBOARD_BACKEND.into(),
            value: NamespaceValue::Blob {
                mime,
                bytes: byte_len,
                text,
                preview,
                raw_bytes,
            },
        })
    }

    pub fn set_clipboard(
        args: &[String],
        blob: Option<(&str, &[u8])>,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let t0 = Instant::now();
        let (mime, payload): (String, Vec<u8>) = if let Some((m, data)) = blob {
            (normalize_mime(m), data.to_vec())
        } else {
            let arg0 = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing value or blob payload for `system.clipboard`".into(),
                hint: "Example: `s2 set clipboard \"hello\" [text/plain]` or `s2 set clipboard --in shot.png image/png`".into(),
            })?;
            let mime = args
                .get(1)
                .map(|m| normalize_mime(m))
                .unwrap_or_else(|| "text/plain".into());
            let bytes = if !mime.starts_with("text/") && Path::new(arg0).is_file() {
                std::fs::read(arg0).map_err(|e| {
                    S2Error::Adapter(format!("failed to read clipboard payload `{arg0}`: {e}"))
                })?
            } else {
                arg0.as_bytes().to_vec()
            };
            (mime, bytes)
        };

        let byte_len = payload.len() as u64;
        let preview = if mime.starts_with("text/") {
            let s = String::from_utf8_lossy(&payload);
            s.chars().take(64).collect::<String>()
        } else {
            format!("<{mime}, {byte_len} bytes>")
        };

        let prev_mimes = collect_clipboard_mimes().unwrap_or_default();
        let prev_summary = prev_mimes.first().map(|m| {
            serde_json::json!({
                "mime": m.mime,
                "bytes": m.bytes,
                "formats": prev_mimes.len()
            })
        });

        let native_action = match mime.as_str() {
            "text/plain" => format!("SetClipboardData(CF_UNICODETEXT, {byte_len} bytes)"),
            "text/html" => {
                format!("SetClipboardData(\"HTML Format\" + CF_UNICODETEXT, {byte_len} bytes)")
            }
            "text/uri-list" => format!("SetClipboardData(CF_HDROP, {byte_len} bytes)"),
            "image/png" => format!("SetClipboardData(\"PNG\", {byte_len} bytes)"),
            "image/jpeg" => format!("SetClipboardData(\"image/jpeg\" + \"JFIF\", {byte_len} bytes)"),
            "image/bmp" => format!("SetClipboardData(CF_DIB + \"image/bmp\", {byte_len} bytes)"),
            other => format!("SetClipboardData(\"{other}\", {byte_len} bytes)"),
        };

        if !dry_run {
            let _clip = ClipboardGuard::open()?;
            // SAFETY: Clipboard is open via `ClipboardGuard`.
            unsafe { EmptyClipboard() }
                .map_err(|e| S2Error::Adapter(format!("EmptyClipboard failed: {e}")))?;

            match mime.as_str() {
                "text/plain" => {
                    let text = String::from_utf8_lossy(&payload);
                    write_unicode_text(&text)?;
                }
                "text/html" => {
                    let html = String::from_utf8_lossy(&payload);
                    let cf_html = register_format("HTML Format")?;
                    let wrapped = wrap_cf_html(&html);
                    write_hglobal_format(cf_html, &wrapped)?;
                    write_unicode_text(&html)?;
                }
                "text/uri-list" => {
                    let list = String::from_utf8_lossy(&payload);
                    write_hdrop(&list)?;
                }
                "image/png" => {
                    let cf_png = register_format("PNG")?;
                    write_hglobal_format(cf_png, &payload)?;
                }
                "image/jpeg" => {
                    let cf_jpeg = register_format("image/jpeg")?;
                    let cf_jfif = register_format("JFIF")?;
                    write_hglobal_format(cf_jpeg, &payload)?;
                    write_hglobal_format(cf_jfif, &payload)?;
                }
                "image/bmp" => {
                    let dib = strip_bmp_file_header(&payload);
                    write_hglobal_format(CF_DIB_U32, dib)?;
                    let cf_bmp = register_format("image/bmp")?;
                    let full_bmp = wrap_dib_as_bmp(dib);
                    write_hglobal_format(cf_bmp, &full_bmp)?;
                }
                custom => {
                    let cf_custom = register_format(custom)?;
                    write_hglobal_format(cf_custom, &payload)?;
                }
            }
        }

        Ok(NamespaceReceipt {
            namespace: "system.clipboard".into(),
            verb: "set".into(),
            dry_run,
            outcome: if dry_run { "planned_dry_run" } else { "applied" }.into(),
            backend: CLIPBOARD_BACKEND.into(),
            elevation_required: false,
            elapsed_ms: elapsed_ms(t0),
            previous: prev_summary,
            current: Some(serde_json::json!({
                "mime": mime,
                "bytes": byte_len,
                "preview": preview
            })),
            message: format!(
                "{} clipboard payload ({mime}, {byte_len} bytes)",
                if dry_run {
                    "Dry-run plan: would write"
                } else {
                    "Wrote"
                }
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 clipboard.mime".into()),
        })
    }

    pub fn run_clipboard_clear(dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let t0 = Instant::now();
        let prev_count = collect_clipboard_mimes().map(|v| v.len()).unwrap_or(0);

        if !dry_run {
            let _clip = ClipboardGuard::open()?;
            // SAFETY: Clipboard is open via `ClipboardGuard`.
            unsafe { EmptyClipboard() }
                .map_err(|e| S2Error::Adapter(format!("EmptyClipboard failed: {e}")))?;
        }

        Ok(NamespaceReceipt {
            namespace: "system.clipboard.clear".into(),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run { "planned_dry_run" } else { "applied" }.into(),
            backend: CLIPBOARD_BACKEND.into(),
            elevation_required: false,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!({ "formats": prev_count })),
            current: Some(serde_json::json!({ "formats": if dry_run { prev_count } else { 0 } })),
            message: format!(
                "{} all clipboard formats",
                if dry_run {
                    "Dry-run plan: would clear"
                } else {
                    "Cleared"
                }
            ),
            native_action: Some("OpenClipboard + EmptyClipboard + CloseClipboard".into()),
            inspect_cmd: Some("s2 clipboard.mime".into()),
        })
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn slugify_and_deduplicate_device_names() {
        assert_eq!(slugify_device_name("Stereo Mix"), "stereo-mix");
        assert_eq!(
            slugify_device_name("Speakers (Realtek Audio)"),
            "speakers-realtek-audio"
        );
        assert_eq!(
            slugify_device_name("  USB-C   Headset (2.4GHz)!! "),
            "usb-c-headset-2-4ghz"
        );
        assert_eq!(slugify_device_name("   "), "audio-device");

        let slugs = deduplicate_slugs([
            "Speakers (Realtek Audio)",
            "Stereo Mix",
            "Speakers (Realtek Audio)",
            "Speakers (Realtek Audio)",
        ]);
        assert_eq!(
            slugs,
            vec![
                "speakers-realtek-audio",
                "stereo-mix",
                "speakers-realtek-audio-2",
                "speakers-realtek-audio-3",
            ]
        );
    }

    #[test]
    fn parse_volume_and_mute_tokens() {
        assert_eq!(parse_volume_level("system.audio.volume", "0.5").unwrap(), 0.5);
        assert_eq!(parse_volume_level("system.audio.volume", "50%").unwrap(), 0.5);
        assert_eq!(parse_volume_level("system.audio.volume", "0%").unwrap(), 0.0);
        assert_eq!(parse_volume_level("system.audio.volume", "100%").unwrap(), 1.0);
        assert_eq!(parse_volume_level("system.audio.volume", "12.5%").unwrap(), 0.125);
        assert!(parse_volume_level("system.audio.volume", "-0.1").is_err());
        assert!(parse_volume_level("system.audio.volume", "1.5").is_err());
        assert!(parse_volume_level("system.audio.volume", "120%").is_err());
        assert!(parse_volume_level("system.audio.volume", "NaN").is_err());

        assert!(parse_mute_token("system.audio.muted", "true", false).unwrap());
        assert!(parse_mute_token("system.audio.muted", "on", false).unwrap());
        assert!(!parse_mute_token("system.audio.muted", "off", true).unwrap());
        assert!(!parse_mute_token("system.audio.muted", "false", true).unwrap());
        assert!(parse_mute_token("system.audio.muted", "toggle", false).unwrap());
        assert!(!parse_mute_token("system.audio.muted", "toggle", true).unwrap());
        assert!(parse_mute_token("system.audio.muted", "maybe", false).is_err());
    }

    #[test]
    fn color_and_wallpaper_fit_mapping() {
        let hex = normalize_color_token("1E1E2E").unwrap();
        assert_eq!(hex, "#1e1e2e");
        assert_eq!(parse_hex_rgb(&hex).unwrap(), (0x1e, 0x1e, 0x2e));
        assert_eq!(
            parse_hex_rgb(&normalize_color_token("copper").unwrap()).unwrap(),
            (0xb8, 0x73, 0x33)
        );

        for (fit, style, tile) in [
            ("cover", "10", "0"),
            ("contain", "6", "0"),
            ("fill", "2", "0"),
            ("tile", "0", "1"),
            ("center", "0", "0"),
            ("span", "22", "0"),
        ] {
            assert_eq!(appearance::fit_to_wallpaper_style(fit), Some((style, tile)));
            assert_eq!(appearance::wallpaper_style_to_fit(style, tile), fit);
        }
        assert_eq!(appearance::fit_to_wallpaper_style("stretch"), None);
    }

    #[test]
    fn parse_w32tm_status_cases() {
        let synced_out = "\
Leap Indicator: 0(no warning)
Stratum: 3 (secondary reference - syncd by (S)NTP)
Precision: -23 (119.209ns per tick)
Source: time.windows.com,0x9
";
        assert_eq!(
            clock::parse_w32tm_status(synced_out, true),
            (true, "time.windows.com".into())
        );

        let cmos_out = "\
Leap Indicator: 3(not synchronized)
Stratum: 0 (unspecified)
Source: Local CMOS Clock
";
        assert_eq!(
            clock::parse_w32tm_status(cmos_out, true),
            (false, "Local CMOS Clock".into())
        );

        assert_eq!(
            clock::parse_w32tm_status("The service has not been started. (0x80070426)", false),
            (false, String::new())
        );
    }

    #[test]
    fn cf_html_wrap_and_strip_roundtrip() {
        let snippet = "<p><strong>Hello</strong> S²</p>";
        let wrapped = clipboard::wrap_cf_html(snippet);
        let text = String::from_utf8_lossy(&wrapped);
        assert!(text.starts_with("Version:0.9\r\nStartHTML:"));
        assert!(text.contains("<!--StartFragment--><p><strong>Hello</strong> S²</p><!--EndFragment-->"));
        assert_eq!(clipboard::strip_cf_html(&wrapped), snippet);
    }

    #[test]
    fn bmp_header_wrap_and_strip_roundtrip() {
        // Minimal 1x1 24-bit BI_RGB BITMAPINFOHEADER (40 bytes) + 4 bytes pixel row
        let mut dib = vec![0u8; 44];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize = 40
        dib[4..8].copy_from_slice(&1i32.to_le_bytes()); // biWidth = 1
        dib[8..12].copy_from_slice(&1i32.to_le_bytes()); // biHeight = 1
        dib[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes = 1
        dib[14..16].copy_from_slice(&24u16.to_le_bytes()); // biBitCount = 24
        dib[40..44].copy_from_slice(&[0x11, 0x22, 0x33, 0x00]);

        let bmp = clipboard::wrap_dib_as_bmp(&dib);
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(u32::from_le_bytes([bmp[2], bmp[3], bmp[4], bmp[5]]), 58);
        assert_eq!(u32::from_le_bytes([bmp[10], bmp[11], bmp[12], bmp[13]]), 54);
        assert_eq!(clipboard::strip_bmp_file_header(&bmp), dib.as_slice());
        // Wrapping an already-wrapped BMP is idempotent
        assert_eq!(clipboard::wrap_dib_as_bmp(&bmp), bmp);
    }

    #[test]
    fn file_uri_roundtrip() {
        let path = r"C:\Users\Leo\My Pictures\shot 1.png";
        let uri = clipboard::path_to_file_uri(path);
        assert_eq!(uri, "file:///C:/Users/Leo/My%20Pictures/shot%201.png");
        assert_eq!(clipboard::file_uri_to_path(&uri), path);
    }

    #[test]
    fn wasapi_subformat_guids_and_extensible_detection() {
        // Verify exact KSDATAFORMAT_SUBTYPE GUID fields.
        assert_eq!(audio::KSDATAFORMAT_SUBTYPE_PCM_GUID.data1, 0x0000_0001);
        assert_eq!(audio::KSDATAFORMAT_SUBTYPE_PCM_GUID.data2, 0x0000);
        assert_eq!(audio::KSDATAFORMAT_SUBTYPE_PCM_GUID.data3, 0x0010);
        assert_eq!(
            audio::KSDATAFORMAT_SUBTYPE_PCM_GUID.data4,
            [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]
        );
        assert_eq!(
            audio::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID.data1,
            0x0000_0003
        );
        assert_eq!(audio::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID.data2, 0x0000);
        assert_eq!(audio::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID.data3, 0x0010);
        assert_eq!(
            audio::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID.data4,
            [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]
        );

        // Plain WAVEFORMATEX tags
        assert_eq!(
            audio::detect_sample_format(audio::WAVE_FORMAT_IEEE_FLOAT_TAG, 32, None).unwrap(),
            audio::WasapiSampleFormat::Float32
        );
        assert_eq!(
            audio::detect_sample_format(audio::WAVE_FORMAT_PCM_TAG, 16, None).unwrap(),
            audio::WasapiSampleFormat::Pcm16
        );
        assert_eq!(
            audio::detect_sample_format(audio::WAVE_FORMAT_PCM_TAG, 32, None).unwrap(),
            audio::WasapiSampleFormat::Pcm32
        );
        assert!(audio::detect_sample_format(audio::WAVE_FORMAT_PCM_TAG, 24, None).is_err());

        // WAVEFORMATEXTENSIBLE SubFormat detection
        assert_eq!(
            audio::detect_sample_format(
                audio::WAVE_FORMAT_EXTENSIBLE_TAG,
                32,
                Some(audio::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID)
            )
            .unwrap(),
            audio::WasapiSampleFormat::Float32
        );
        assert_eq!(
            audio::detect_sample_format(
                audio::WAVE_FORMAT_EXTENSIBLE_TAG,
                16,
                Some(audio::KSDATAFORMAT_SUBTYPE_PCM_GUID)
            )
            .unwrap(),
            audio::WasapiSampleFormat::Pcm16
        );
        assert_eq!(
            audio::detect_sample_format(
                audio::WAVE_FORMAT_EXTENSIBLE_TAG,
                32,
                Some(audio::KSDATAFORMAT_SUBTYPE_PCM_GUID)
            )
            .unwrap(),
            audio::WasapiSampleFormat::Pcm32
        );
        assert!(
            audio::detect_sample_format(audio::WAVE_FORMAT_EXTENSIBLE_TAG, 32, None).is_err()
        );
        assert!(
            audio::detect_sample_format(
                audio::WAVE_FORMAT_EXTENSIBLE_TAG,
                32,
                Some(GUID::from_u128(0xdeadbeef_0000_0000_0000_000000000000))
            )
            .is_err()
        );

        // Parse real WAVEFORMATEXTENSIBLE struct via pointer (7.1 8-ch 48kHz IEEE Float32)
        let ext = WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: audio::WAVE_FORMAT_EXTENSIBLE_TAG,
                nChannels: 8,
                nSamplesPerSec: 48_000,
                nAvgBytesPerSec: 48_000 * 32,
                nBlockAlign: 32,
                wBitsPerSample: 32,
                cbSize: 22,
            },
            Samples: windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: 32,
            },
            dwChannelMask: 0x0000_063F,
            SubFormat: audio::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID,
        };
        let (ch, sr, block_align, fmt) =
            audio::parse_waveformat_ex(std::ptr::addr_of!(ext).cast::<WAVEFORMATEX>()).unwrap();
        assert_eq!(ch, 8);
        assert_eq!(sr, 48_000);
        assert_eq!(block_align, 32);
        assert_eq!(fmt, audio::WasapiSampleFormat::Float32);
    }

    #[test]
    fn wasapi_buffer_decoding_float32_pcm16_pcm32_and_silence() {
        // 1. IEEE Float32 (including NaN sanitization and clamping)
        let f32_input: [f32; 4] = [0.0, 0.5, -0.75, f32::NAN];
        let mut f32_bytes = Vec::new();
        for v in f32_input {
            f32_bytes.extend_from_slice(&v.to_ne_bytes());
        }
        let decoded_f32 = audio::decode_wasapi_buffer(
            &f32_bytes,
            2,
            2,
            audio::WasapiSampleFormat::Float32,
            false,
        );
        assert_eq!(decoded_f32, vec![0.0, 0.5, -0.75, 0.0]);

        // 2. PCM16 (`i16 as f32 / 32768.0`)
        let pcm16_input: [i16; 4] = [0, 16_384, -32_768, 32_767];
        let mut pcm16_bytes = Vec::new();
        for v in pcm16_input {
            pcm16_bytes.extend_from_slice(&v.to_ne_bytes());
        }
        let decoded_pcm16 = audio::decode_wasapi_buffer(
            &pcm16_bytes,
            2,
            2,
            audio::WasapiSampleFormat::Pcm16,
            false,
        );
        assert_eq!(decoded_pcm16.len(), 4);
        assert_eq!(decoded_pcm16[0], 0.0);
        assert!((decoded_pcm16[1] - 0.5).abs() < 1e-6);
        assert!((decoded_pcm16[2] - (-1.0)).abs() < 1e-6);
        assert!((decoded_pcm16[3] - (32_767.0 / 32_768.0)).abs() < 1e-6);

        // 3. PCM32 (`i32 as f32 / 2147483648.0`)
        let pcm32_input: [i32; 4] = [0, 1_073_741_824, i32::MIN, i32::MAX];
        let mut pcm32_bytes = Vec::new();
        for v in pcm32_input {
            pcm32_bytes.extend_from_slice(&v.to_ne_bytes());
        }
        let decoded_pcm32 = audio::decode_wasapi_buffer(
            &pcm32_bytes,
            2,
            2,
            audio::WasapiSampleFormat::Pcm32,
            false,
        );
        assert_eq!(decoded_pcm32.len(), 4);
        assert_eq!(decoded_pcm32[0], 0.0);
        assert!((decoded_pcm32[1] - 0.5).abs() < 1e-6);
        assert!((decoded_pcm32[2] - (-1.0)).abs() < 1e-6);
        assert!((decoded_pcm32[3] - 1.0).abs() < 1e-6);

        // 4. AUDCLNT_BUFFERFLAGS_SILENT emits exact `frames * channels` zeros ignoring buffer bytes
        let decoded_silent = audio::decode_wasapi_buffer(
            &pcm16_bytes,
            3,
            2,
            audio::WasapiSampleFormat::Pcm16,
            true,
        );
        assert_eq!(decoded_silent, vec![0.0_f32; 6]);
    }

    #[test]
    fn wasapi_device_invalidated_hresult_detection() {
        assert!(audio::is_wasapi_device_invalidated(
            AUDCLNT_E_DEVICE_INVALIDATED
        ));
        assert!(audio::is_wasapi_device_invalidated(
            AUDCLNT_E_SERVICE_NOT_RUNNING
        ));
        assert!(audio::is_wasapi_device_invalidated(
            AUDCLNT_E_RESOURCES_INVALIDATED
        ));
        assert!(audio::is_wasapi_device_invalidated(
            AUDCLNT_E_ENDPOINT_CREATE_FAILED
        ));
        assert!(!audio::is_wasapi_device_invalidated(HRESULT(0)));
    }

    #[test]
    fn virtual_display_namespace_capabilities_and_read_report() {
        let caps = namespace_capabilities();
        let vd_desc = caps
            .iter()
            .find(|d| d.namespace == "system.display.virtual")
            .expect("system.display.virtual descriptor");
        assert_eq!(vd_desc.backend, "windows/wddm-idd");
        assert_eq!(vd_desc.access, NamespaceAccess::Ro);

        let synth = crate::display::WindowsVirtualDisplayStatus {
            backend: crate::display::VIRTUAL_DISPLAY_BACKEND,
            available: true,
            active: true,
            physical_monitors: 1,
            virtual_drivers: vec!["Parsec Virtual Display Adapter".into()],
            reason: None,
        };
        let report = build_virtual_display_read_report(&synth);
        assert_eq!(report.namespace, "system.display.virtual");
        assert_eq!(report.backend, "windows/wddm-idd");
        match report.value {
            NamespaceValue::Subtree { entries } => {
                assert_eq!(entries.get("active"), Some(&serde_json::json!(true)));
                assert_eq!(
                    entries.get("demand_activated"),
                    Some(&serde_json::json!(true))
                );
                assert_eq!(
                    entries.get("physical_monitors"),
                    Some(&serde_json::json!(1))
                );
                assert_eq!(
                    entries.get("virtual_drivers"),
                    Some(&serde_json::json!(["Parsec Virtual Display Adapter"]))
                );
                assert_eq!(
                    entries.get("backend"),
                    Some(&serde_json::json!("windows/wddm-idd"))
                );
            }
            other => panic!("expected Subtree, got {other:?}"),
        }

        let path = NamespacePath::parse("display.virtual").unwrap();
        let live = namespace_get(&path, None).expect("get display.virtual");
        assert_eq!(live.namespace, "system.display.virtual");
        let set_err = namespace_set(&path, &["on".into()], None, true).unwrap_err();
        assert!(matches!(set_err, S2Error::Query { .. }));
    }

    #[test]
    fn system_name_get_dry_run_set_and_rfc1123_validation() {
        // 1. Advertised in capabilities
        let caps = namespace_capabilities();
        let desc = caps
            .iter()
            .find(|d| d.namespace == "system.name")
            .expect("system.name capability descriptor");
        assert_eq!(desc.backend, HOSTNAME_BACKEND);
        assert_eq!(desc.monikers, "hostname");
        assert_eq!(desc.access, NamespaceAccess::Rw);
        assert_eq!(desc.sensitivity, NamespaceSensitivity::Privileged);
        assert!(desc.elevation_required);

        // 2. Live read via `system.name` and `hostname` moniker
        let before = crate::host::read_hostname();
        assert!(!before.is_empty());
        for raw_path in ["system.name", "hostname"] {
            let path = NamespacePath::parse(raw_path).unwrap();
            let rep = namespace_get(&path, None).expect(raw_path);
            assert_eq!(rep.namespace, "system.name");
            assert_eq!(rep.kind, NamespaceKind::Property);
            assert_eq!(rep.access, NamespaceAccess::Rw);
            assert_eq!(rep.sensitivity, NamespaceSensitivity::Privileged);
            assert_eq!(rep.backend, HOSTNAME_BACKEND);
            assert_eq!(
                rep.value,
                NamespaceValue::String {
                    value: before.clone()
                }
            );
        }

        // 3. Dry-run set plans cleanly with zero mutation and reboot notice
        let path = NamespacePath::parse("system.name").unwrap();
        let receipt = namespace_set(&path, &["win-node-99".into()], None, true)
            .expect("dry-run set system.name");
        assert_eq!(receipt.namespace, "system.name");
        assert_eq!(receipt.verb, "set");
        assert!(receipt.dry_run);
        assert_eq!(receipt.outcome, "planned_dry_run");
        assert_eq!(receipt.backend, HOSTNAME_BACKEND);
        assert!(receipt.elevation_required);
        assert_eq!(receipt.current, Some(serde_json::json!("win-node-99")));
        assert_eq!(
            receipt.native_action.as_deref(),
            Some("SetComputerNameExW(ComputerNamePhysicalDnsHostname, \"win-node-99\")")
        );
        assert_eq!(receipt.inspect_cmd.as_deref(), Some("s2 get system.name"));
        assert!(
            receipt.message.to_ascii_lowercase().contains("reboot"),
            "expected reboot notice in message: {}",
            receipt.message
        );
        // Hostname MUST remain unchanged after dry-run
        assert_eq!(crate::host::read_hostname(), before);

        // 4. RFC-1123 validation rejects invalid hostnames & extra args
        for bad in ["bad;rm -rf /", "-bad", "bad-", "a.b", ""] {
            let err = namespace_set(&path, &[bad.into()], None, true)
                .expect_err(&format!("expected `{bad}` to be rejected"));
            assert!(matches!(err, S2Error::Query { .. }));
        }
        let multi_err = namespace_set(&path, &["win".into(), "node".into()], None, true)
            .expect_err("multiple args must be rejected");
        assert!(matches!(multi_err, S2Error::Query { .. }));
    }
}
