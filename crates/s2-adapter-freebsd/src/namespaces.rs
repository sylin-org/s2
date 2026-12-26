use crate::cmd::{CMD_TIMEOUT, PROBE_TIMEOUT, command_in_path, run_cmd_capture};
use s2_engine::S2Error;
use s2_spec::{
    AudioDeviceRecord, AudioDirection, NamespaceAccess, NamespaceDescriptor, NamespaceKind,
    NamespacePath, NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity, NamespaceValue,
    normalize_color_token, system_events_descriptor, system_name_descriptor, validate_hostname,
    wave1_namespace_descriptors,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PROBE_CACHE_TTL: Duration = Duration::from_secs(2);

// ============================================================================
// HONEST CAPABILITY PROBE
// ============================================================================

/// Detected FreeBSD audio backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioBackend {
    None,
    OssMixer,
}

impl AudioBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::OssMixer => "freebsd/oss-mixer",
        }
    }
}

/// Snapshot of genuinely available Tier-0 namespaces on this FreeBSD host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FreeBsdNamespaceProbe {
    pub audio: AudioBackend,
}

impl FreeBsdNamespaceProbe {
    pub fn with_oss_audio() -> Self {
        Self {
            audio: AudioBackend::OssMixer,
        }
    }

    pub fn headless_no_audio() -> Self {
        Self {
            audio: AudioBackend::None,
        }
    }
}

/// Cached or pinned namespace probe stored on `FreeBsdAdapter`.
#[derive(Clone, Debug)]
pub struct CachedProbe {
    pub probe: FreeBsdNamespaceProbe,
    pub pinned: bool,
    pub captured_at: Instant,
}

/// Stateful TTY ANSI appearance colors (OSC 10 / OSC 11).
#[derive(Clone, Debug)]
pub struct TtyAppearanceState {
    pub background_color: String,
    pub foreground_color: String,
}

impl Default for TtyAppearanceState {
    fn default() -> Self {
        let (fg, bg) = parse_colorfgbg_env(std::env::var("COLORFGBG").ok().as_deref());
        Self {
            background_color: bg,
            foreground_color: fg,
        }
    }
}

pub fn parse_colorfgbg_env(raw: Option<&str>) -> (String, String) {
    let default_fg = "#ffffff".to_owned();
    let default_bg = "#000000".to_owned();
    let Some(val) = raw else {
        return (default_fg, default_bg);
    };
    let parts: Vec<&str> = val.split(';').collect();
    if parts.len() < 2 {
        return (default_fg, default_bg);
    }
    let map_idx = |tok: &str, fallback: &str| -> String {
        match tok.trim().parse::<u8>() {
            Ok(0) => "#000000".to_owned(),
            Ok(7) => "#c0c0c0".to_owned(),
            Ok(15) => "#ffffff".to_owned(),
            _ => fallback.to_owned(),
        }
    };
    let fg = map_idx(parts[0], "#ffffff");
    let bg = map_idx(parts[parts.len() - 1], "#000000");
    (fg, bg)
}

pub fn probe_host_namespaces() -> FreeBsdNamespaceProbe {
    let has_oss = fs::read_to_string("/dev/sndstat")
        .ok()
        .map(|s| !parse_sndstat(&s).is_empty())
        .unwrap_or(false);
    FreeBsdNamespaceProbe {
        audio: if has_oss {
            AudioBackend::OssMixer
        } else {
            AudioBackend::None
        },
    }
}

pub fn resolve_probe(cache: &Mutex<Option<CachedProbe>>) -> FreeBsdNamespaceProbe {
    if let Ok(guard) = cache.lock()
        && let Some(ref entry) = *guard
        && (entry.pinned || entry.captured_at.elapsed() < PROBE_CACHE_TTL)
    {
        return entry.probe.clone();
    }

    let fresh = probe_host_namespaces();
    if let Ok(mut guard) = cache.lock() {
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

/// Builds the honest FreeBSD capability catalog:
/// - `system.audio.*` only when `/dev/sndstat` exposes `pcm*` devices (`freebsd/oss-mixer`)
/// - `system.clock.*` always (`freebsd/posix-clock`)
/// - `system.appearance`, `.background.color`, `.foreground.color` (`freebsd/tty-ansi`; no desktop wallpaper/theme)
/// - `system.events` (`freebsd/diff`)
pub fn build_capabilities(probe: &FreeBsdNamespaceProbe) -> Vec<NamespaceDescriptor> {
    let all = wave1_namespace_descriptors(
        probe.audio.label(),
        "freebsd/tty-ansi",
        "freebsd/posix-clock",
        "none",
    );

    let mut out = Vec::with_capacity(all.len());
    for mut desc in all {
        if desc.namespace.starts_with("system.audio") {
            if probe.audio == AudioBackend::None {
                continue;
            }
            // OSS mixer does not provide real-time PCM spectrum capture yet; omit spectrum stream honestly.
            if desc.namespace == "system.audio.spectrum" {
                continue;
            }
            out.push(desc);
        } else if desc.namespace.starts_with("system.appearance") {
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
                _ => continue,
            }
        } else if desc.namespace.starts_with("system.clock") {
            out.push(desc);
        } else if desc.namespace.starts_with("system.clipboard") {
            continue;
        }
    }

    out.push(system_name_descriptor("freebsd/hostname+sysrc"));
    out.push(system_events_descriptor("freebsd/diff"));
    out
}

fn capability_unavailable(
    probe: &FreeBsdNamespaceProbe,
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
// SUBSYSTEM 1: SYSTEM.AUDIO.* (FREEBSD OSS /dev/sndstat + mixer)
// ============================================================================

/// Parsed `pcm<N>` device line from `/dev/sndstat`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OssPcmDevice {
    pub unit: u32,
    pub name: String,
    pub has_play: bool,
    pub has_rec: bool,
    pub is_default: bool,
}

/// Parsed volume and mute state from FreeBSD 14/15 `mixer -f /dev/mixer<N>`.
#[derive(Clone, Debug, PartialEq)]
pub struct OssMixerState {
    pub playback_volume: f64,
    pub playback_muted: bool,
    pub recording_volume: f64,
    pub recording_muted: bool,
}

impl Default for OssMixerState {
    fn default() -> Self {
        Self {
            playback_volume: 1.0,
            playback_muted: false,
            recording_volume: 0.75,
            recording_muted: false,
        }
    }
}

/// Parses FreeBSD `/dev/sndstat` output into structured [`OssPcmDevice`] rows.
///
/// Supports `(play)`, `(rec)`, `(play/rec)`, and `default` markers.
pub fn parse_sndstat(content: &str) -> Vec<OssPcmDevice> {
    let mut devices = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        let Some(after_pcm) = line.strip_prefix("pcm") else {
            continue;
        };
        let Some((unit_str, rest)) = after_pcm.split_once(':') else {
            continue;
        };
        let Ok(unit) = unit_str.trim().parse::<u32>() else {
            continue;
        };

        let name = if let Some(lt) = rest.find('<')
            && let Some(gt) = rest[lt + 1..].find('>')
        {
            rest[lt + 1..lt + 1 + gt].trim().to_owned()
        } else {
            format!("pcm{unit}")
        };

        let tail_after_name = rest
            .rfind('>')
            .map(|idx| &rest[idx + 1..])
            .unwrap_or(rest)
            .to_ascii_lowercase();

        let has_play_rec = tail_after_name.contains("(play/rec)")
            || tail_after_name.contains("(rec/play)");
        let has_play = has_play_rec
            || tail_after_name.contains("(play)")
            || tail_after_name.contains("play");
        let has_rec = has_play_rec
            || tail_after_name.contains("(rec)")
            || tail_after_name.contains("/rec)");
        let is_default = tail_after_name
            .split_whitespace()
            .any(|tok| tok.trim_matches(['(', ')']) == "default");

        devices.push(OssPcmDevice {
            unit,
            name,
            has_play,
            has_rec,
            is_default,
        });
    }

    devices
}

fn parse_lr_volume(token: &str) -> Option<f64> {
    let (l_raw, r_raw) = token.split_once(':')?;
    let l = l_raw.trim().parse::<f64>().ok()?;
    let r = r_raw.trim().parse::<f64>().ok()?;
    if !l.is_finite() || !r.is_finite() {
        return None;
    }
    let avg = (l + r) / 2.0;
    // FreeBSD 14/15 prints 0.00..=1.00; older FreeBSD prints 0..=100.
    let norm = if avg > 1.0 { avg / 100.0 } else { avg };
    let clamped = norm.clamp(0.0, 1.0);
    Some((clamped * 100.0).round() / 100.0)
}

/// Parses FreeBSD 14/15 `mixer -f /dev/mixer<N>` output (e.g. `vol = 0.85:0.85 pbk`).
pub fn parse_freebsd_mixer(output: &str) -> OssMixerState {
    let mut state = OssMixerState::default();
    let mut saw_vol = false;
    let mut saw_rec = false;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        // FreeBSD 14/15 format: `vol = 0.85:0.85 pbk` or `vol = 0.85:0.85 pbk mute`
        if let Some((lhs, rhs)) = line.split_once('=') {
            let control = lhs.trim().to_ascii_lowercase();
            let tokens: Vec<&str> = rhs.split_whitespace().collect();
            let Some(level_tok) = tokens.first() else {
                continue;
            };
            let Some(vol) = parse_lr_volume(level_tok) else {
                continue;
            };
            let muted = tokens.iter().skip(1).any(|t| {
                let low = t.to_ascii_lowercase();
                low == "mute" || low == "muted" || low == "(muted)"
            });

            match control.as_str() {
                "vol" => {
                    state.playback_volume = vol;
                    state.playback_muted = muted;
                    saw_vol = true;
                }
                "pcm" if !saw_vol => {
                    state.playback_volume = vol;
                    state.playback_muted = muted;
                }
                "rec" => {
                    state.recording_volume = vol;
                    state.recording_muted = muted;
                    saw_rec = true;
                }
                "mic" if !saw_rec => {
                    state.recording_volume = vol;
                    state.recording_muted = muted;
                }
                _ => {}
            }
        } else if let Some(rest) = line.strip_prefix("Mixer ") {
            // Legacy FreeBSD format fallback: `Mixer vol is currently set to 85:85`
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if let (Some(ctrl), Some(level_tok)) = (parts.first(), parts.last())
                && let Some(vol) = parse_lr_volume(level_tok)
            {
                match ctrl.to_ascii_lowercase().as_str() {
                    "vol" => {
                        state.playback_volume = vol;
                        saw_vol = true;
                    }
                    "pcm" if !saw_vol => state.playback_volume = vol,
                    "rec" => {
                        state.recording_volume = vol;
                        saw_rec = true;
                    }
                    "mic" if !saw_rec => state.recording_volume = vol,
                    _ => {}
                }
            }
        }
    }

    state
}

/// Synthesizes S² [`AudioDeviceRecord`] rows from parsed `/dev/sndstat`, default unit,
/// and per-unit `mixer` states.
pub fn build_oss_audio_devices(
    pcm_devices: &[OssPcmDevice],
    default_unit: Option<u32>,
    mixer_states: &BTreeMap<u32, OssMixerState>,
) -> Vec<AudioDeviceRecord> {
    let mut records = Vec::new();
    let effective_default = default_unit.or_else(|| {
        pcm_devices
            .iter()
            .find(|d| d.is_default)
            .map(|d| d.unit)
            .or_else(|| pcm_devices.first().map(|d| d.unit))
    });

    for dev in pcm_devices {
        let mixer = mixer_states.get(&dev.unit).cloned().unwrap_or_default();
        let is_default = effective_default == Some(dev.unit);

        if dev.has_play {
            records.push(AudioDeviceRecord {
                id: format!("pcm{}", dev.unit),
                native_id: dev.unit.to_string(),
                name: dev.name.clone(),
                direction: AudioDirection::Playback,
                is_default,
                connected: true,
                volume: mixer.playback_volume,
                muted: mixer.playback_muted,
                channels: 2,
                layout: "stereo".to_owned(),
                sample_rate_hz: 48_000,
            });
        }
        if dev.has_rec {
            let id = if dev.has_play {
                format!("pcm{}-rec", dev.unit)
            } else {
                format!("pcm{}", dev.unit)
            };
            records.push(AudioDeviceRecord {
                id,
                native_id: dev.unit.to_string(),
                name: dev.name.clone(),
                direction: AudioDirection::Recording,
                is_default,
                connected: true,
                volume: mixer.recording_volume,
                muted: mixer.recording_muted,
                channels: 2,
                layout: "stereo".to_owned(),
                sample_rate_hz: 48_000,
            });
        }
    }

    records
}

fn read_default_sound_unit() -> Option<u32> {
    run_cmd_capture("sysctl", &["-n", "hw.snd.default_unit"], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success)
        .and_then(|o| o.stdout_string().trim().parse::<u32>().ok())
}

fn read_live_oss_audio_devices() -> Result<Vec<AudioDeviceRecord>, String> {
    let sndstat = fs::read_to_string("/dev/sndstat")
        .map_err(|e| format!("failed to read `/dev/sndstat`: {e}"))?;
    let pcm_devices = parse_sndstat(&sndstat);
    if pcm_devices.is_empty() {
        return Ok(Vec::new());
    }

    let default_unit = read_default_sound_unit();
    let mut mixer_states = BTreeMap::new();
    for dev in &pcm_devices {
        let dev_path = format!("/dev/mixer{}", dev.unit);
        if let Ok(out) = run_cmd_capture("mixer", &["-f", &dev_path], PROBE_TIMEOUT)
            && (out.success || !out.stdout.is_empty())
        {
            mixer_states.insert(dev.unit, parse_freebsd_mixer(&out.stdout_string()));
        }
    }

    Ok(build_oss_audio_devices(
        &pcm_devices,
        default_unit,
        &mixer_states,
    ))
}

fn default_device(devs: &[AudioDeviceRecord], dir: AudioDirection) -> Option<&AudioDeviceRecord> {
    devs.iter()
        .find(|d| d.direction == dir && d.is_default)
        .or_else(|| devs.iter().find(|d| d.direction == dir))
}

fn find_audio_device<'a>(
    devs: &'a [AudioDeviceRecord],
    dir: Option<AudioDirection>,
    key: &str,
) -> Option<&'a AudioDeviceRecord> {
    let low = key.trim().to_ascii_lowercase();
    devs.iter().find(|d| {
        dir.is_none_or(|want| d.direction == want)
            && (d.id.eq_ignore_ascii_case(&low)
                || d.native_id.eq_ignore_ascii_case(&low)
                || d.name.to_ascii_lowercase() == low)
    })
}

fn parse_volume_token(namespace: &str, raw: &str) -> Result<f64, S2Error> {
    let trimmed = raw.trim();
    let val = if let Some(pct) = trimmed.strip_suffix('%') {
        pct.trim().parse::<f64>().map(|v| v / 100.0)
    } else {
        trimmed.parse::<f64>()
    }
    .map_err(|_| S2Error::Query {
        domain: namespace.to_owned(),
        message: format!("invalid volume `{raw}` (expected float 0.0..=1.0 or percentage 0%..=100%)"),
        hint: "Example: `s2 set audio.volume 0.5` or `s2 set audio.volume 50%`.".into(),
    })?;

    if !val.is_finite() || !(0.0..=1.0).contains(&val) {
        return Err(S2Error::Query {
            domain: namespace.to_owned(),
            message: format!("volume `{raw}` out of range (expected 0.0..=1.0)"),
            hint: "Use a scalar between 0.0 and 1.0 (e.g. `0.75`).".into(),
        });
    }
    Ok((val * 100.0).round() / 100.0)
}

fn parse_mute_token(namespace: &str, raw: &str, current: bool) -> Result<bool, S2Error> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "on" | "yes" | "mute" => Ok(true),
        "false" | "0" | "off" | "no" | "unmute" => Ok(false),
        "toggle" => Ok(!current),
        other => Err(S2Error::Query {
            domain: namespace.to_owned(),
            message: format!("invalid mute value `{other}`"),
            hint: "Expected: `true`, `false`, `on`, `off`, or `toggle`.".into(),
        }),
    }
}

/// Pure dry-run/plan builder for FreeBSD OSS mixer mutations (used in tests and live execution).
pub fn plan_oss_audio_set(
    devices: &[AudioDeviceRecord],
    path: &NamespacePath,
    args: &[String],
) -> Result<(NamespaceReceipt, String, Vec<String>), S2Error> {
    let backend = AudioBackend::OssMixer.label().to_owned();

    if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key) {
        let dir = match col.as_str() {
            "system.audio.devices.playback" => Some(AudioDirection::Playback),
            "system.audio.devices.recording" => Some(AudioDirection::Recording),
            _ => None,
        };
        let dev = find_audio_device(devices, dir, item_key).ok_or_else(|| S2Error::NotFound {
            domain: col.clone(),
            id: item_key.clone(),
        })?;
        let mixer_dev = format!("/dev/mixer{}", dev.native_id);
        let control = match dev.direction {
            AudioDirection::Playback => "vol",
            AudioDirection::Recording => "rec",
        };
        return match path.member.as_deref() {
            Some("volume") => {
                let raw = args.first().ok_or_else(|| S2Error::Parse {
                    message: format!("missing volume value for `{}`", path.canonical),
                    hint: "Example: `s2 set audio.devices.playback/pcm0.volume 0.5`".into(),
                })?;
                let level = parse_volume_token(&path.canonical, raw)?;
                let ctl_arg = format!("{control}={level:.2}");
                let cmd_args = vec!["-f".into(), mixer_dev, ctl_arg];
                let native_action = format!("mixer {}", cmd_args.join(" "));
                let receipt = NamespaceReceipt {
                    namespace: path.canonical.clone(),
                    verb: "set".into(),
                    dry_run: true,
                    outcome: "planned_dry_run".into(),
                    backend,
                    elevation_required: false,
                    elapsed_ms: 0,
                    previous: Some(json!(dev.volume)),
                    current: Some(json!(level)),
                    message: format!(
                        "Dry-run plan: would set `{}` volume -> {level:.2}",
                        dev.id
                    ),
                    native_action: Some(native_action),
                    inspect_cmd: Some(format!("s2 get {}", path.canonical)),
                };
                Ok((receipt, "mixer".into(), cmd_args))
            }
            Some("muted") => {
                let raw = args.first().ok_or_else(|| S2Error::Parse {
                    message: format!("missing mute boolean for `{}`", path.canonical),
                    hint: "Example: `s2 set audio.devices.playback/pcm0.muted true`".into(),
                })?;
                let muted = parse_mute_token(&path.canonical, raw, dev.muted)?;
                let flag = if muted { "1" } else { "0" };
                let ctl_arg = format!("{control}.mute={flag}");
                let cmd_args = vec!["-f".into(), mixer_dev, ctl_arg];
                let native_action = format!("mixer {}", cmd_args.join(" "));
                let receipt = NamespaceReceipt {
                    namespace: path.canonical.clone(),
                    verb: "set".into(),
                    dry_run: true,
                    outcome: "planned_dry_run".into(),
                    backend,
                    elevation_required: false,
                    elapsed_ms: 0,
                    previous: Some(json!(dev.muted)),
                    current: Some(json!(muted)),
                    message: format!("Dry-run plan: would set `{}` mute -> {muted}", dev.id),
                    native_action: Some(native_action),
                    inspect_cmd: Some(format!("s2 get {}", path.canonical)),
                };
                Ok((receipt, "mixer".into(), cmd_args))
            }
            _ => Err(S2Error::Query {
                domain: path.canonical.clone(),
                message: format!(
                    "audio device member `{}` is not writable (writable: `volume`, `muted`)",
                    path.canonical
                ),
                hint: "Try `.volume` or `.muted`.".into(),
            }),
        };
    }

    match path.canonical.as_str() {
        "system.audio.volume" => {
            let raw = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing volume for `system.audio.volume`".into(),
                hint: "Example: `s2 set audio.volume 0.6`".into(),
            })?;
            let level = parse_volume_token("system.audio.volume", raw)?;
            let def = default_device(devices, AudioDirection::Playback);
            let unit = def.map(|d| d.native_id.as_str()).unwrap_or("0");
            let prev = def.map(|d| d.volume);
            let cmd_args = vec![
                "-f".into(),
                format!("/dev/mixer{unit}"),
                format!("vol={level:.2}"),
            ];
            let native_action = format!("mixer {}", cmd_args.join(" "));
            let receipt = NamespaceReceipt {
                namespace: "system.audio.volume".into(),
                verb: "set".into(),
                dry_run: true,
                outcome: "planned_dry_run".into(),
                backend,
                elevation_required: false,
                elapsed_ms: 0,
                previous: prev.map(|v| json!(v)),
                current: Some(json!(level)),
                message: format!("Dry-run plan: would set master audio volume -> {level:.2}"),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.audio.volume".into()),
            };
            Ok((receipt, "mixer".into(), cmd_args))
        }
        "system.audio.muted" => {
            let raw = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing boolean for `system.audio.muted`".into(),
                hint: "Example: `s2 set audio.muted true` or `s2 set audio.muted toggle`".into(),
            })?;
            let def = default_device(devices, AudioDirection::Playback);
            let unit = def.map(|d| d.native_id.as_str()).unwrap_or("0");
            let prev = def.map(|d| d.muted);
            let muted = parse_mute_token("system.audio.muted", raw, prev.unwrap_or(false))?;
            let flag = if muted { "1" } else { "0" };
            let cmd_args = vec![
                "-f".into(),
                format!("/dev/mixer{unit}"),
                format!("vol.mute={flag}"),
            ];
            let native_action = format!("mixer {}", cmd_args.join(" "));
            let receipt = NamespaceReceipt {
                namespace: "system.audio.muted".into(),
                verb: "set".into(),
                dry_run: true,
                outcome: "planned_dry_run".into(),
                backend,
                elevation_required: false,
                elapsed_ms: 0,
                previous: prev.map(|v| json!(v)),
                current: Some(json!(muted)),
                message: format!("Dry-run plan: would set master audio mute -> {muted}"),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.audio.muted".into()),
            };
            Ok((receipt, "mixer".into(), cmd_args))
        }
        "system.audio.device.playback" => {
            let target = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing device id for `system.audio.device.playback`".into(),
                hint: "List IDs with `s2 audio.devices.playback` (e.g. `pcm0`, `pcm1`).".into(),
            })?;
            let dev = find_audio_device(devices, Some(AudioDirection::Playback), target)
                .ok_or_else(|| S2Error::NotFound {
                    domain: "system.audio.devices.playback".into(),
                    id: target.clone(),
                })?;
            let prev_id = default_device(devices, AudioDirection::Playback).map(|d| d.id.clone());
            let sysctl_arg = format!("hw.snd.default_unit={}", dev.native_id);
            let cmd_args = vec![sysctl_arg];
            let native_action = format!("sysctl {}", cmd_args.join(" "));
            let receipt = NamespaceReceipt {
                namespace: "system.audio.device.playback".into(),
                verb: "set".into(),
                dry_run: true,
                outcome: "planned_dry_run".into(),
                backend,
                elevation_required: true,
                elapsed_ms: 0,
                previous: prev_id.map(|v| json!(v)),
                current: Some(json!(dev.id)),
                message: format!(
                    "Dry-run plan: would set default OSS playback unit -> `{}` (`{}`)",
                    dev.id, dev.name
                ),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.audio.device.playback".into()),
            };
            Ok((receipt, "sysctl".into(), cmd_args))
        }
        other => Err(S2Error::Query {
            domain: other.to_owned(),
            message: format!("capability `{other}` is not writable on FreeBSD OSS mixer"),
            hint: "Writable audio properties: `system.audio.volume`, `system.audio.muted`, `system.audio.device.playback`.".into(),
        }),
    }
}

fn get_audio_namespace(
    probe: &FreeBsdNamespaceProbe,
    host: &str,
    path: &NamespacePath,
) -> Result<NamespaceReadReport, S2Error> {
    if probe.audio == AudioBackend::None {
        return Err(capability_unavailable(
            probe,
            host,
            &path.canonical,
            "no OSS `pcm*` audio devices reported by `/dev/sndstat` on this FreeBSD host",
        ));
    }

    let devices = read_live_oss_audio_devices().map_err(S2Error::Adapter)?;
    let backend = probe.audio.label().to_owned();

    if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key) {
        let dir = match col.as_str() {
            "system.audio.devices.playback" => Some(AudioDirection::Playback),
            "system.audio.devices.recording" => Some(AudioDirection::Recording),
            _ => None,
        };
        let dev = find_audio_device(&devices, dir, item_key).ok_or_else(|| S2Error::NotFound {
            domain: col.clone(),
            id: item_key.clone(),
        })?;

        return match path.member.as_deref() {
            None => {
                let mut entries = BTreeMap::new();
                entries.insert("id".into(), json!(dev.id));
                entries.insert("native_id".into(), json!(dev.native_id));
                entries.insert("name".into(), json!(dev.name));
                entries.insert("direction".into(), json!(dev.direction.as_str()));
                entries.insert("is_default".into(), json!(dev.is_default));
                entries.insert("connected".into(), json!(dev.connected));
                entries.insert("volume".into(), json!(dev.volume));
                entries.insert("muted".into(), json!(dev.muted));
                Ok(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Control,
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
            Some(other) => Err(S2Error::Query {
                domain: path.canonical.clone(),
                message: format!("unknown audio device member `{other}`"),
                hint: "Supported members: `volume`, `muted`.".into(),
            }),
        };
    }

    let def_play = default_device(&devices, AudioDirection::Playback);
    let def_rec = default_device(&devices, AudioDirection::Recording);

    match path.canonical.as_str() {
        "system.audio" => {
            let mut entries = BTreeMap::new();
            entries.insert("volume".into(), json!(def_play.map_or(0.0, |d| d.volume)));
            entries.insert("muted".into(), json!(def_play.is_some_and(|d| d.muted)));
            entries.insert(
                "device.playback".into(),
                json!(def_play.map_or("", |d| d.id.as_str())),
            );
            entries.insert(
                "device.recording".into(),
                json!(def_rec.map_or("", |d| d.id.as_str())),
            );
            entries.insert("devices.count".into(), json!(devices.len()));
            Ok(NamespaceReadReport {
                namespace: "system.audio".into(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Subtree { entries },
            })
        }
        "system.audio.volume" => Ok(NamespaceReadReport {
            namespace: "system.audio.volume".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::Float {
                value: def_play.map_or(0.0, |d| d.volume),
            },
        }),
        "system.audio.muted" => Ok(NamespaceReadReport {
            namespace: "system.audio.muted".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::Bool {
                value: def_play.is_some_and(|d| d.muted),
            },
        }),
        "system.audio.device.playback" => Ok(NamespaceReadReport {
            namespace: "system.audio.device.playback".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::String {
                value: def_play.map_or_else(String::new, |d| d.id.clone()),
            },
        }),
        "system.audio.device.recording" => Ok(NamespaceReadReport {
            namespace: "system.audio.device.recording".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::String {
                value: def_rec.map_or_else(String::new, |d| d.id.clone()),
            },
        }),
        "system.audio.devices"
        | "system.audio.devices.playback"
        | "system.audio.devices.recording" => {
            let filter_dir = match path.canonical.as_str() {
                "system.audio.devices.playback" => Some(AudioDirection::Playback),
                "system.audio.devices.recording" => Some(AudioDirection::Recording),
                _ => None,
            };
            let mut entries = BTreeMap::new();
            for d in devices
                .iter()
                .filter(|d| filter_dir.is_none_or(|want| d.direction == want))
            {
                entries.insert(d.id.clone(), json!(d));
            }
            Ok(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Collection,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Subtree { entries },
            })
        }
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("audio capability `{other}` is not available on this FreeBSD host"),
        )),
    }
}

fn set_audio_namespace(
    probe: &FreeBsdNamespaceProbe,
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
            "no OSS `pcm*` audio devices reported by `/dev/sndstat` on this FreeBSD host",
        ));
    }

    let devices = read_live_oss_audio_devices().map_err(S2Error::Adapter)?;
    let (plan, prog, cmd_args) = plan_oss_audio_set(&devices, path, args)?;
    if dry_run {
        return Ok(plan);
    }

    let started = Instant::now();
    let refs: Vec<&str> = cmd_args.iter().map(String::as_str).collect();
    let out = run_cmd_capture(&prog, &refs, CMD_TIMEOUT).map_err(S2Error::Adapter)?;
    let elapsed_ms = started.elapsed().as_millis() as u64;

    if !out.success {
        let stderr = out.stderr_string().trim().to_owned();
        let auth_err = stderr.to_ascii_lowercase().contains("operation not permitted")
            || stderr.to_ascii_lowercase().contains("permission denied");
        return Ok(NamespaceReceipt {
            dry_run: false,
            outcome: if auth_err {
                "elevation_required".into()
            } else {
                "failed".into()
            },
            elapsed_ms,
            message: format!(
                "`{}` failed: {}",
                plan.native_action.as_deref().unwrap_or(&prog),
                stderr
            ),
            ..plan
        });
    }

    Ok(NamespaceReceipt {
        dry_run: false,
        outcome: "applied".into(),
        elapsed_ms,
        message: plan.message.replace("Dry-run plan: would set", "Set"),
        ..plan
    })
}

// ============================================================================
// SUBSYSTEM 2: SYSTEM.CLOCK.* (FREEBSD /var/db/zoneinfo + ntpq / chronyc / ntpd)
// ============================================================================

/// Parsed NTP synchronization status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NtpStatus {
    pub synced: bool,
    pub server: String,
}

/// Formats Unix epoch seconds into ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`) using
/// Howard Hinnant's civil-from-days algorithm.
pub fn format_unix_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Normalizes `date +%Y-%m-%dT%H:%M:%S%z` offsets (`-0500` -> `-05:00`).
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

/// Extracts an IANA timezone from an `/etc/localtime` symlink target path.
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

/// Parses `ntpq -pn` output, detecting the active system peer (`*<remote>`).
pub fn parse_ntpq_pn(output: &str) -> NtpStatus {
    for raw_line in output.lines() {
        if let Some(rest) = raw_line.strip_prefix('*')
            && let Some(remote) = rest.split_whitespace().next()
            && !remote.is_empty()
        {
            return NtpStatus {
                synced: true,
                server: remote.to_owned(),
            };
        }
    }
    NtpStatus::default()
}

/// Parses `chronyc tracking` output into [`NtpStatus`].
pub fn parse_chronyc_tracking(output: &str) -> NtpStatus {
    let mut server = String::new();
    let mut synced = false;
    for raw_line in output.lines() {
        let Some((k, v)) = raw_line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        if key == "reference id" {
            if let Some(s) = val.find('(')
                && let Some(e) = val.rfind(')')
                && e > s + 1
            {
                server = val[s + 1..e].trim().to_owned();
            }
        } else if key == "leap status" {
            synced = !val.eq_ignore_ascii_case("not synchronised")
                && !val.eq_ignore_ascii_case("not synchronized");
        }
    }
    NtpStatus { synced, server }
}

fn read_host_timezone() -> String {
    if let Ok(zone) = fs::read_to_string("/var/db/zoneinfo") {
        let trimmed = zone.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(link) = fs::read_link("/etc/localtime")
        && let Some(tz) = parse_localtime_symlink(&link.to_string_lossy())
    {
        return tz;
    }
    if let Ok(tz) = std::env::var("TZ") {
        let trimmed = tz.trim().trim_start_matches(':');
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    "UTC".to_owned()
}

fn read_host_local_iso8601(utc_fallback: &str) -> String {
    run_cmd_capture("date", &["+%Y-%m-%dT%H:%M:%S%z"], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success)
        .map(|o| normalize_iso8601_offset(&o.stdout_string()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| utc_fallback.to_owned())
}

fn read_host_ntp_status() -> NtpStatus {
    if command_in_path("ntpq")
        && let Ok(out) = run_cmd_capture("ntpq", &["-pn"], PROBE_TIMEOUT)
        && out.success
    {
        let st = parse_ntpq_pn(&out.stdout_string());
        if st.synced || !st.server.is_empty() {
            return st;
        }
    }
    if command_in_path("chronyc")
        && let Ok(out) = run_cmd_capture("chronyc", &["tracking"], PROBE_TIMEOUT)
        && out.success
    {
        return parse_chronyc_tracking(&out.stdout_string());
    }
    if let Ok(out) = run_cmd_capture("service", &["ntpd", "status"], PROBE_TIMEOUT)
        && out.stdout_string().to_ascii_lowercase().contains("is running")
    {
        return NtpStatus {
            synced: true,
            server: "ntpd".to_owned(),
        };
    }
    NtpStatus::default()
}

fn is_valid_host_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

fn is_valid_timezone_token(tz: &str) -> bool {
    !tz.is_empty()
        && !tz.starts_with('/')
        && !tz.contains("..")
        && tz.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b':')
        })
}

fn get_clock_namespace(
    probe: &FreeBsdNamespaceProbe,
    host: &str,
    path: &NamespacePath,
) -> Result<NamespaceReadReport, S2Error> {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let utc = format_unix_utc(now_secs);
    let backend = "freebsd/posix-clock".to_owned();

    match path.canonical.as_str() {
        "system.clock" => {
            let local = read_host_local_iso8601(&utc);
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
        "system.clock.utc" => Ok(NamespaceReadReport {
            namespace: "system.clock.utc".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend,
            value: NamespaceValue::DateTime { value: utc },
        }),
        "system.clock.local" => Ok(NamespaceReadReport {
            namespace: "system.clock.local".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend,
            value: NamespaceValue::DateTime {
                value: read_host_local_iso8601(&utc),
            },
        }),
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
        "system.clock.ntp" => {
            let ntp = read_host_ntp_status();
            let mut entries = BTreeMap::new();
            entries.insert("synced".into(), json!(ntp.synced));
            entries.insert("server".into(), json!(ntp.server));
            Ok(NamespaceReadReport {
                namespace: "system.clock.ntp".into(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            })
        }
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
            format!("clock capability `{other}` is not registered on this FreeBSD host"),
        )),
    }
}

fn set_clock_namespace(
    probe: &FreeBsdNamespaceProbe,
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
                    message: "missing IANA timezone for `system.clock.timezone`".into(),
                    hint: "Example: `s2 set clock.timezone America/New_York`".into(),
                })?;
            if !is_valid_timezone_token(tz) {
                return Err(S2Error::Query {
                    domain: "system.clock.timezone".into(),
                    message: format!("invalid timezone `{tz}`"),
                    hint: "Expected an IANA identifier such as `UTC` or `America/New_York`.".into(),
                });
            }
            let prev_tz = read_host_timezone();
            let native_action = format!("tzsetup {tz}");
            let backend = "freebsd/posix-clock".to_owned();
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
                        "Dry-run plan: would set FreeBSD timezone -> `{tz}` via `{native_action}` (requires elevation)"
                    ),
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get system.clock.timezone".into()),
                });
            }

            let started = Instant::now();
            let out = run_cmd_capture("tzsetup", &[tz], CMD_TIMEOUT).map_err(S2Error::Adapter)?;
            let elapsed_ms = started.elapsed().as_millis() as u64;
            if !out.success {
                return Ok(NamespaceReceipt {
                    namespace: "system.clock.timezone".into(),
                    verb: "set".into(),
                    dry_run: false,
                    outcome: "failed".into(),
                    backend,
                    elevation_required: true,
                    elapsed_ms,
                    previous: Some(json!(prev_tz)),
                    current: Some(json!(read_host_timezone())),
                    message: format!("`{native_action}` failed: {}", out.stderr_string().trim()),
                    native_action: Some(native_action),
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
                message: format!("Set FreeBSD timezone -> `{tz}`"),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.clock.timezone".into()),
            })
        }
        "system.clock"
        | "system.clock.utc"
        | "system.clock.local"
        | "system.clock.ntp"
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
            format!("clock capability `{other}` is not writable on this host"),
        )),
    }
}

/// Plans or executes `system.clock.sync` via `ntpdate <server>` or `service ntpd onestart`.
pub fn run_clock_sync(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let server = args.first().map(|s| s.trim()).filter(|s| !s.is_empty());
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
    let (program, cmd_args, native_action): (&str, Vec<&str>, String) = match server {
        Some(srv) => ("ntpdate", vec![srv], format!("ntpdate {srv}")),
        None => (
            "service",
            vec!["ntpd", "onestart"],
            "service ntpd onestart".into(),
        ),
    };
    let backend = "freebsd/posix-clock".to_owned();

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
            message: format!(
                "Dry-run plan: would synchronize FreeBSD clock via `{native_action}` (requires elevation)"
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.clock".into()),
        });
    }

    let started = Instant::now();
    let out = run_cmd_capture(program, &cmd_args, CMD_TIMEOUT).map_err(S2Error::Adapter)?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let after = read_host_ntp_status();

    if !out.success {
        return Ok(NamespaceReceipt {
            namespace: "system.clock.sync".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "failed".into(),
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
            message: format!("`{native_action}` failed: {}", out.stderr_string().trim()),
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
        message: format!("Triggered FreeBSD NTP clock sync via `{native_action}`"),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.clock".into()),
    })
}

// ============================================================================
// SUBSYSTEM 3: SYSTEM.APPEARANCE.* (FREEBSD TTY ANSI OSC 10 / OSC 11)
// ============================================================================

fn emit_osc_color(code: u8, hex_color: &str) {
    if io::stdout().is_terminal() {
        let mut out = io::stdout();
        let _ = write!(out, "\x1b]{code};{hex_color}\x07");
        let _ = out.flush();
    }
}

fn get_appearance_namespace(
    probe: &FreeBsdNamespaceProbe,
    tty_state: &Mutex<TtyAppearanceState>,
    host: &str,
    path: &NamespacePath,
) -> Result<NamespaceReadReport, S2Error> {
    let state = tty_state
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|p| p.into_inner().clone());
    let backend = "freebsd/tty-ansi".to_owned();

    match path.canonical.as_str() {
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
                "FreeBSD TTY ANSI appearance exposes console colors only (no desktop theme/wallpaper session)",
            ))
        }
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("appearance capability `{other}` is not available in FreeBSD TTY ANSI mode"),
        )),
    }
}

fn set_appearance_namespace(
    probe: &FreeBsdNamespaceProbe,
    tty_state: &Mutex<TtyAppearanceState>,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let backend = "freebsd/tty-ansi".to_owned();
    let outcome = if dry_run {
        "planned_dry_run"
    } else {
        "applied"
    };

    match path.canonical.as_str() {
        "system.appearance.background.color" | "system.appearance.foreground.color" => {
            let is_bg = path.canonical == "system.appearance.background.color";
            let raw = args.first().ok_or_else(|| S2Error::Parse {
                message: format!("missing color token for `{}`", path.canonical),
                hint: "Example: `s2 set appearance.background.color #101820`".into(),
            })?;
            let normalized = normalize_color_token(raw).map_err(|msg| S2Error::Query {
                domain: path.canonical.clone(),
                message: msg,
                hint: "Use 6-digit hex (`#rrggbb`), 3-digit hex (`#rgb`), or named color.".into(),
            })?;
            let osc_code: u8 = if is_bg { 11 } else { 10 };
            let native_action = format!("OSC {osc_code} ({normalized})");

            let prev = {
                let mut guard = match tty_state.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                let old = if is_bg {
                    guard.background_color.clone()
                } else {
                    guard.foreground_color.clone()
                };
                if !dry_run {
                    if is_bg {
                        guard.background_color = normalized.clone();
                    } else {
                        guard.foreground_color = normalized.clone();
                    }
                }
                old
            };

            if !dry_run {
                emit_osc_color(osc_code, &normalized);
            }

            Ok(NamespaceReceipt {
                namespace: path.canonical.clone(),
                verb: "set".into(),
                dry_run,
                outcome: outcome.into(),
                backend,
                elevation_required: false,
                elapsed_ms: 0,
                previous: Some(json!(prev)),
                current: Some(json!(normalized)),
                message: format!(
                    "{} TTY {} color -> `{normalized}`",
                    if dry_run { "Dry-run plan: would set" } else { "Set" },
                    if is_bg { "background" } else { "foreground" }
                ),
                native_action: Some(native_action),
                inspect_cmd: Some(format!("s2 get {}", path.canonical)),
            })
        }
        "system.appearance.theme" | "system.appearance.background.image" => {
            Err(capability_unavailable(
                probe,
                host,
                &path.canonical,
                "FreeBSD TTY ANSI appearance exposes console colors only (no desktop theme/wallpaper session)",
            ))
        }
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("appearance capability `{other}` is not writable in FreeBSD TTY ANSI mode"),
        )),
    }
}

// ============================================================================
// SUBSYSTEM 4: SYSTEM.NAME (FREEBSD HOSTNAME + SYSRC)
// ============================================================================

const HOSTNAME_BACKEND: &str = "freebsd/hostname+sysrc";

fn read_freebsd_hostname() -> Result<String, S2Error> {
    if let Ok(out) = run_cmd_capture("sysctl", &["-n", "kern.hostname"], CMD_TIMEOUT)
        && out.success
    {
        let trimmed = out.stdout_string().trim().to_owned();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
    }
    let out = run_cmd_capture("hostname", &[], CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to read FreeBSD hostname: {e}")))?;
    if !out.success {
        return Err(S2Error::Adapter(format!(
            "`hostname` failed: {}",
            out.stderr_string().trim()
        )));
    }
    let trimmed = out.stdout_string().trim().to_owned();
    if trimmed.is_empty() {
        return Err(S2Error::Adapter("FreeBSD hostname returned empty string".into()));
    }
    Ok(trimmed)
}

/// Pure dry-run planner for FreeBSD `set system.name <hostname>` (zero subprocesses).
pub fn plan_freebsd_set_hostname(current: &str, target: &str) -> NamespaceReceipt {
    let native_action = format!("hostname {target} && sysrc hostname=\"{target}\"");
    let message = if current == target {
        format!(
            "Dry-run plan: host is already named `{target}`; no change required (mDNS/Koi identity unchanged)"
        )
    } else {
        format!(
            "Dry-run plan: would rename FreeBSD host `{current}` -> `{target}` via `{native_action}` (requires elevation; restart S² daemon / Koi to re-register mDNS & mesh identity)"
        )
    };
    NamespaceReceipt {
        namespace: "system.name".into(),
        verb: "set".into(),
        dry_run: true,
        outcome: "planned_dry_run".into(),
        backend: HOSTNAME_BACKEND.into(),
        elevation_required: true,
        elapsed_ms: 0,
        previous: Some(json!(current)),
        current: Some(json!(target)),
        message,
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.name".into()),
    }
}

fn get_system_name() -> Result<NamespaceReadReport, S2Error> {
    let value = read_freebsd_hostname()?;
    Ok(NamespaceReadReport {
        namespace: "system.name".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Privileged,
        backend: HOSTNAME_BACKEND.into(),
        value: NamespaceValue::String { value },
    })
}

fn set_system_name(
    host: &str,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if args.is_empty() {
        return Err(S2Error::Parse {
            message: "missing hostname value for `system.name`".into(),
            hint: "Example: `s2 set system.name bsd-node-01 --dry-run`".into(),
        });
    }
    if args.len() > 1 {
        return Err(S2Error::Query {
            domain: "system.name".into(),
            message: format!(
                "invalid hostname `{}`: expected a single RFC-1123 label without whitespace",
                args.join(" ")
            ),
            hint: "Use a single RFC-1123 label (1..=63 ASCII letters, digits, and `-`, e.g. `bsd-node-01`).".into(),
        });
    }
    let target = validate_hostname(&args[0]).map_err(|msg| S2Error::Query {
        domain: "system.name".into(),
        message: msg,
        hint: "Use a single RFC-1123 label (1..=63 ASCII letters, digits, and `-`, e.g. `bsd-node-01`).".into(),
    })?;

    if dry_run {
        return Ok(plan_freebsd_set_hostname(host, &target));
    }

    let current = read_freebsd_hostname().unwrap_or_else(|_| host.to_owned());
    let native_action = format!("hostname {target} && sysrc hostname=\"{target}\"");
    if current == target {
        return Ok(NamespaceReceipt {
            namespace: "system.name".into(),
            verb: "set".into(),
            dry_run: false,
            outcome: "no_op".into(),
            backend: HOSTNAME_BACKEND.into(),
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
    let out_live = run_cmd_capture("hostname", &[&target], CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to execute `hostname {target}`: {e}")))?;
    if !out_live.success {
        return Err(S2Error::Adapter(format!(
            "`hostname {target}` failed (root privileges required): {}",
            out_live.stderr_string().trim()
        )));
    }

    let sysrc_arg = format!("hostname={target}");
    let out_sysrc = run_cmd_capture("sysrc", &[&sysrc_arg], CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to execute `sysrc {sysrc_arg}`: {e}")))?;
    if !out_sysrc.success {
        return Err(S2Error::Adapter(format!(
            "`sysrc {sysrc_arg}` failed (root privileges required): {}",
            out_sysrc.stderr_string().trim()
        )));
    }

    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    Ok(NamespaceReceipt {
        namespace: "system.name".into(),
        verb: "set".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend: HOSTNAME_BACKEND.into(),
        elevation_required: true,
        elapsed_ms,
        previous: Some(json!(current)),
        current: Some(json!(target)),
        message: format!(
            "Renamed FreeBSD host `{current}` -> `{target}` via `{native_action}` (restart S² daemon / Koi to re-register mDNS & mesh identity)"
        ),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.name".into()),
    })
}

// ============================================================================
// PUBLIC ADAPTER ENTRYPOINTS
// ============================================================================

pub fn namespace_capabilities(cache: &Mutex<Option<CachedProbe>>) -> Vec<NamespaceDescriptor> {
    let probe = resolve_probe(cache);
    build_capabilities(&probe)
}

pub fn namespace_audio_devices(
    cache: &Mutex<Option<CachedProbe>>,
    host: &str,
) -> Result<Vec<AudioDeviceRecord>, S2Error> {
    let probe = resolve_probe(cache);
    if probe.audio == AudioBackend::None {
        return Err(capability_unavailable(
            &probe,
            host,
            "system.audio.devices",
            "no OSS `pcm*` audio devices reported by `/dev/sndstat` on this FreeBSD host",
        ));
    }
    read_live_oss_audio_devices().map_err(S2Error::Adapter)
}

pub fn namespace_get(
    cache: &Mutex<Option<CachedProbe>>,
    tty_state: &Mutex<TtyAppearanceState>,
    host: &str,
    path: &NamespacePath,
) -> Result<NamespaceReadReport, S2Error> {
    if matches!(path.canonical.as_str(), "system.name"|"system.host.name") {
        return get_system_name();
    }

    let probe = resolve_probe(cache);

    if let Some(ref col) = path.collection
        && matches!(
            col.as_str(),
            "system.audio.devices"
                | "system.audio.devices.playback"
                | "system.audio.devices.recording"
        )
    {
        return get_audio_namespace(&probe, host, path);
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

    Err(capability_unavailable(
        &probe,
        host,
        &path.canonical,
        format!(
            "capability `{}` is not available on this FreeBSD host",
            path.canonical
        ),
    ))
}

pub fn namespace_set(
    cache: &Mutex<Option<CachedProbe>>,
    tty_state: &Mutex<TtyAppearanceState>,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if matches!(path.canonical.as_str(), "system.name"|"system.host.name") {
        return set_system_name(host, args, dry_run);
    }

    let probe = resolve_probe(cache);

    if let Some(ref col) = path.collection
        && matches!(
            col.as_str(),
            "system.audio.devices"
                | "system.audio.devices.playback"
                | "system.audio.devices.recording"
        )
    {
        return set_audio_namespace(&probe, host, path, args, dry_run);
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

    Err(capability_unavailable(
        &probe,
        host,
        &path.canonical,
        format!(
            "capability `{}` is not writable on this FreeBSD host",
            path.canonical
        ),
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
        "system.clock.sync" => run_clock_sync(args, dry_run),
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
                    format!("action `{other}` is not available on this FreeBSD host"),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREEBSD_SNDSTAT_FIXTURE: &str = "\
Installed devices:
pcm0: <Realtek ALC225 (Analog 2.0+HP)> (play) default
pcm1: <Intel GeminiLake (HDMI/DP 8ch)> (play)
pcm2: <USB Audio Codec> (play/rec)
pcm3: <USB Condenser Mic> (rec)
No devices installed from userspace.
";

    const FREEBSD_MIXER_PCM0_FIXTURE: &str = "\
pcm0:mixer: <Realtek ALC225 (Analog 2.0+HP)> on hdaa0 (play) (default)
    vol       = 0.85:0.85     pbk
    pcm       = 1.00:1.00     pbk
    speaker   = 0.75:0.75     pbk
";

    const FREEBSD_MIXER_MUTED_FIXTURE: &str = "\
pcm2:mixer: <USB Audio Codec> on ua0 (play/rec)
    vol       = 0.60:0.60     pbk mute
    rec       = 0.40:0.40     rec src
";

    #[test]
    fn parses_sndstat_mixer_and_plans_oss_dry_run_mutations() {
        let pcm = parse_sndstat(FREEBSD_SNDSTAT_FIXTURE);
        assert_eq!(pcm.len(), 4);
        assert_eq!(pcm[0].unit, 0);
        assert_eq!(pcm[0].name, "Realtek ALC225 (Analog 2.0+HP)");
        assert!(pcm[0].has_play && !pcm[0].has_rec && pcm[0].is_default);
        assert!(pcm[2].has_play && pcm[2].has_rec);
        assert!(!pcm[3].has_play && pcm[3].has_rec);

        let m0 = parse_freebsd_mixer(FREEBSD_MIXER_PCM0_FIXTURE);
        assert!((m0.playback_volume - 0.85).abs() < 1e-6);
        assert!(!m0.playback_muted);

        let m2 = parse_freebsd_mixer(FREEBSD_MIXER_MUTED_FIXTURE);
        assert!((m2.playback_volume - 0.60).abs() < 1e-6);
        assert!(m2.playback_muted);
        assert!((m2.recording_volume - 0.40).abs() < 1e-6);

        let mut states = BTreeMap::new();
        states.insert(0, m0);
        states.insert(2, m2);
        let devices = build_oss_audio_devices(&pcm, Some(0), &states);
        // pcm0 (play), pcm1 (play), pcm2 (play + rec), pcm3 (rec) = 5 records
        assert_eq!(devices.len(), 5);
        assert_eq!(devices[0].id, "pcm0");
        assert!(devices[0].is_default);

        // Dry-run volume set -> `mixer -f /dev/mixer0 vol=0.50`
        let vol_path = NamespacePath::parse("audio.volume").unwrap();
        let (vol_receipt, prog, args) =
            plan_oss_audio_set(&devices, &vol_path, &["0.5".into()]).unwrap();
        assert_eq!(prog, "mixer");
        assert_eq!(args, vec!["-f", "/dev/mixer0", "vol=0.50"]);
        assert_eq!(
            vol_receipt.native_action.as_deref(),
            Some("mixer -f /dev/mixer0 vol=0.50")
        );
        assert_eq!(vol_receipt.backend, "freebsd/oss-mixer");

        // Dry-run mute toggle -> `mixer -f /dev/mixer0 vol.mute=1`
        let mute_path = NamespacePath::parse("audio.muted").unwrap();
        let (mute_receipt, _, mute_args) =
            plan_oss_audio_set(&devices, &mute_path, &["toggle".into()]).unwrap();
        assert_eq!(mute_args, vec!["-f", "/dev/mixer0", "vol.mute=1"]);
        assert_eq!(mute_receipt.current, Some(json!(true)));

        // Dry-run default playback switch -> `sysctl hw.snd.default_unit=1`
        let dev_path = NamespacePath::parse("audio.device.playback").unwrap();
        let (dev_receipt, dev_prog, dev_args) =
            plan_oss_audio_set(&devices, &dev_path, &["pcm1".into()]).unwrap();
        assert_eq!(dev_prog, "sysctl");
        assert_eq!(dev_args, vec!["hw.snd.default_unit=1"]);
        assert_eq!(
            dev_receipt.native_action.as_deref(),
            Some("sysctl hw.snd.default_unit=1")
        );

        // Keyed collection item dry-run -> `mixer -f /dev/mixer2 rec=0.75`
        let rec_item = NamespacePath::parse("audio.devices.recording/pcm2-rec.volume").unwrap();
        let (rec_receipt, rec_prog, rec_args) =
            plan_oss_audio_set(&devices, &rec_item, &["75%".into()]).unwrap();
        assert_eq!(rec_prog, "mixer");
        assert_eq!(rec_args, vec!["-f", "/dev/mixer2", "rec=0.75"]);
        assert_eq!(rec_receipt.current, Some(json!(0.75)));
    }

    #[test]
    fn honest_capability_catalog_omits_audio_when_sndstat_empty_and_omits_desktop_theme() {
        let no_audio = build_capabilities(&FreeBsdNamespaceProbe::headless_no_audio());
        assert!(
            !no_audio.iter().any(|d| d.namespace.starts_with("system.audio")),
            "must omit system.audio.* when /dev/sndstat has 0 pcm devices"
        );
        assert!(no_audio.iter().any(|d| d.namespace == "system.clock"));
        assert!(
            no_audio
                .iter()
                .any(|d| d.namespace == "system.appearance.background.color")
        );
        assert!(
            !no_audio
                .iter()
                .any(|d| d.namespace == "system.appearance.theme")
        );
        assert!(
            no_audio
                .iter()
                .any(|d| d.namespace == "system.events" && d.backend == "freebsd/diff")
        );

        let with_audio = build_capabilities(&FreeBsdNamespaceProbe::with_oss_audio());
        assert!(with_audio.iter().any(|d| {
            d.namespace == "system.audio.volume" && d.backend == "freebsd/oss-mixer"
        }));
    }

    #[test]
    fn clock_and_appearance_helpers_and_dry_run_receipts() {
        assert_eq!(format_unix_utc(1_797_886_912), "2026-12-21T21:01:52Z");
        assert_eq!(
            normalize_iso8601_offset("2026-12-21T16:01:52-0500"),
            "2026-12-21T16:01:52-05:00"
        );
        assert_eq!(
            parse_localtime_symlink("/usr/share/zoneinfo/America/New_York").as_deref(),
            Some("America/New_York")
        );

        let ntpq = "\
     remote           refid      st t when poll reach   delay   offset   jitter
==============================================================================
*203.0.113.10    .GPS.            1 u   42   64  377    8.123   -0.214   0.105
";
        let ntp = parse_ntpq_pn(ntpq);
        assert!(ntp.synced);
        assert_eq!(ntp.server, "203.0.113.10");

        let sync_receipt = run_clock_sync(&["pool.ntp.org".into()], true).unwrap();
        assert!(sync_receipt.dry_run);
        assert_eq!(sync_receipt.outcome, "planned_dry_run");
        assert_eq!(
            sync_receipt.native_action.as_deref(),
            Some("ntpdate pool.ntp.org")
        );

        let cache = Mutex::new(Some(CachedProbe {
            probe: FreeBsdNamespaceProbe::headless_no_audio(),
            pinned: true,
            captured_at: Instant::now(),
        }));
        let tty = Mutex::new(TtyAppearanceState::default());

        let bg_path = NamespacePath::parse("appearance.background.color").unwrap();
        let bg_receipt =
            namespace_set(&cache, &tty, "bsd-node-01", &bg_path, &["#112233".into()], true)
                .unwrap();
        assert_eq!(bg_receipt.outcome, "planned_dry_run");
        assert_eq!(bg_receipt.current, Some(json!("#112233")));
        assert_eq!(bg_receipt.backend, "freebsd/tty-ansi");

        // Requesting desktop theme fails honestly with sibling TTY color hints.
        let theme_path = NamespacePath::parse("appearance.theme").unwrap();
        let err = namespace_get(&cache, &tty, "bsd-node-01", &theme_path).unwrap_err();
        match err {
            S2Error::CapabilityUnavailable { siblings, .. } => {
                assert!(
                    siblings
                        .iter()
                        .any(|s| s == "system.appearance.background.color")
                );
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }
    }

    #[test]
    fn system_name_capability_dry_run_planning_and_validation() {
        // 1. Advertised in capability catalog
        let caps = build_capabilities(&FreeBsdNamespaceProbe::headless_no_audio());
        let desc = caps
            .iter()
            .find(|d| d.namespace == "system.name")
            .expect("system.name capability descriptor");
        assert_eq!(desc.backend, "freebsd/hostname+sysrc");
        assert_eq!(desc.monikers, "hostname");
        assert_eq!(desc.access, NamespaceAccess::Rw);
        assert_eq!(desc.sensitivity, NamespaceSensitivity::Privileged);
        assert!(desc.elevation_required);

        // 2. Pure planner
        let planned = plan_freebsd_set_hostname("bsd-node-01", "bsd-node-02");
        assert_eq!(planned.namespace, "system.name");
        assert_eq!(planned.verb, "set");
        assert!(planned.dry_run);
        assert_eq!(planned.outcome, "planned_dry_run");
        assert_eq!(planned.backend, "freebsd/hostname+sysrc");
        assert!(planned.elevation_required);
        assert_eq!(planned.previous, Some(json!("bsd-node-01")));
        assert_eq!(planned.current, Some(json!("bsd-node-02")));
        assert_eq!(
            planned.native_action.as_deref(),
            Some("hostname bsd-node-02 && sysrc hostname=\"bsd-node-02\"")
        );
        assert_eq!(planned.inspect_cmd.as_deref(), Some("s2 get system.name"));
        assert!(planned.message.contains("mDNS"));

        // 3. Dry-run through `namespace_set` (zero subprocesses, both canonical and `hostname` moniker)
        let cache = Mutex::new(Some(CachedProbe {
            probe: FreeBsdNamespaceProbe::headless_no_audio(),
            pinned: true,
            captured_at: Instant::now(),
        }));
        let tty = Mutex::new(TtyAppearanceState::default());
        for raw_path in ["system.name", "hostname"] {
            let path = NamespacePath::parse(raw_path).unwrap();
            let rec = namespace_set(
                &cache,
                &tty,
                "bsd-node-01",
                &path,
                &["bsd-edge-09".into()],
                true,
            )
            .expect("dry-run set");
            assert_eq!(rec.outcome, "planned_dry_run");
            assert_eq!(
                rec.native_action.as_deref(),
                Some("hostname bsd-edge-09 && sysrc hostname=\"bsd-edge-09\"")
            );
        }

        // 4. RFC-1123 validation rejects invalid hostnames & multi-arg inputs
        let path = NamespacePath::parse("system.name").unwrap();
        for bad in ["bad;rm -rf /", "-bad", "bad-", "a.b", ""] {
            let err = namespace_set(&cache, &tty, "bsd-node-01", &path, &[bad.into()], true)
                .expect_err(&format!("expected `{bad}` to be rejected"));
            assert!(matches!(err, S2Error::Query { .. }));
        }
        let multi_err = namespace_set(
            &cache,
            &tty,
            "bsd-node-01",
            &path,
            &["bsd".into(), "node".into()],
            true,
        )
        .expect_err("multiple args must fail");
        assert!(matches!(multi_err, S2Error::Query { .. }));
    }
}
