use crate::capabilities::capability_unavailable;
use crate::cmd::{CMD_TIMEOUT, PROBE_TIMEOUT, run_cmd_capture};
use crate::probe::{AudioBackend, CachedProbe, FreeBsdNamespaceProbe, resolve_probe};
use s2_engine::S2Error;
use s2_spec::{
    AudioDeviceRecord, AudioDirection, NamespaceAccess, NamespaceKind, NamespacePath,
    NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity, NamespaceValue,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::sync::Mutex;
use std::time::Instant;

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

        let has_play_rec =
            tail_after_name.contains("(play/rec)") || tail_after_name.contains("(rec/play)");
        let has_play =
            has_play_rec || tail_after_name.contains("(play)") || tail_after_name.contains("play");
        let has_rec =
            has_play_rec || tail_after_name.contains("(rec)") || tail_after_name.contains("/rec)");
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
        message: format!(
            "invalid volume `{raw}` (expected float 0.0..=1.0 or percentage 0%..=100%)"
        ),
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
            "system.audio.playback" => Some(AudioDirection::Playback),
            "system.audio.recording" => Some(AudioDirection::Recording),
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
                    message: format!("Dry-run plan: would set `{}` volume -> {level:.2}", dev.id),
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
        "system.audio.playback.volume" => {
            let raw = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing volume for `system.audio.playback.volume`".into(),
                hint: "Example: `s2 set audio.volume 0.6`".into(),
            })?;
            let level = parse_volume_token("system.audio.playback.volume", raw)?;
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
                namespace: "system.audio.playback.volume".into(),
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
                inspect_cmd: Some("s2 get system.audio.playback.volume".into()),
            };
            Ok((receipt, "mixer".into(), cmd_args))
        }
        "system.audio.playback.muted" => {
            let raw = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing boolean for `system.audio.playback.muted`".into(),
                hint: "Example: `s2 set audio.muted true` or `s2 set audio.muted toggle`".into(),
            })?;
            let def = default_device(devices, AudioDirection::Playback);
            let unit = def.map(|d| d.native_id.as_str()).unwrap_or("0");
            let prev = def.map(|d| d.muted);
            let muted = parse_mute_token("system.audio.playback.muted", raw, prev.unwrap_or(false))?;
            let flag = if muted { "1" } else { "0" };
            let cmd_args = vec![
                "-f".into(),
                format!("/dev/mixer{unit}"),
                format!("vol.mute={flag}"),
            ];
            let native_action = format!("mixer {}", cmd_args.join(" "));
            let receipt = NamespaceReceipt {
                namespace: "system.audio.playback.muted".into(),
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
                inspect_cmd: Some("s2 get system.audio.playback.muted".into()),
            };
            Ok((receipt, "mixer".into(), cmd_args))
        }
        "system.audio.playback.default" => {
            let target = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing device id for `system.audio.playback.default`".into(),
                hint: "List IDs with `s2 audio.devices.playback` (e.g. `pcm0`, `pcm1`).".into(),
            })?;
            let dev = find_audio_device(devices, Some(AudioDirection::Playback), target)
                .ok_or_else(|| S2Error::NotFound {
                    domain: "system.audio.playback".into(),
                    id: target.clone(),
                })?;
            let prev_id = default_device(devices, AudioDirection::Playback).map(|d| d.id.clone());
            let sysctl_arg = format!("hw.snd.default_unit={}", dev.native_id);
            let cmd_args = vec![sysctl_arg];
            let native_action = format!("sysctl {}", cmd_args.join(" "));
            let receipt = NamespaceReceipt {
                namespace: "system.audio.playback.default".into(),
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
                inspect_cmd: Some("s2 get system.audio.playback.default".into()),
            };
            Ok((receipt, "sysctl".into(), cmd_args))
        }
        other => Err(S2Error::Query {
            domain: other.to_owned(),
            message: format!("capability `{other}` is not writable on FreeBSD OSS mixer"),
            hint: "Writable audio properties: `system.audio.playback.volume`, `system.audio.playback.muted`, `system.audio.playback.default`.".into(),
        }),
    }
}

pub(crate) fn get_audio_namespace(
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
            "system.audio.playback" => Some(AudioDirection::Playback),
            "system.audio.recording" => Some(AudioDirection::Recording),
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
        "system.audio.playback.volume" => Ok(NamespaceReadReport {
            namespace: "system.audio.playback.volume".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::Float {
                value: def_play.map_or(0.0, |d| d.volume),
            },
        }),
        "system.audio.playback.muted" => Ok(NamespaceReadReport {
            namespace: "system.audio.playback.muted".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::Bool {
                value: def_play.is_some_and(|d| d.muted),
            },
        }),
        "system.audio.playback.default" => Ok(NamespaceReadReport {
            namespace: "system.audio.playback.default".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::String {
                value: def_play.map_or_else(String::new, |d| d.id.clone()),
            },
        }),
        "system.audio.recording.default" => Ok(NamespaceReadReport {
            namespace: "system.audio.recording.default".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::String {
                value: def_rec.map_or_else(String::new, |d| d.id.clone()),
            },
        }),
        "system.audio.inventory" | "system.audio.playback" | "system.audio.recording" => {
            let filter_dir = match path.canonical.as_str() {
                "system.audio.playback" => Some(AudioDirection::Playback),
                "system.audio.recording" => Some(AudioDirection::Recording),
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

pub(crate) fn set_audio_namespace(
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
        let auth_err = stderr
            .to_ascii_lowercase()
            .contains("operation not permitted")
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

/// A read-open DSP descriptor is positive capture evidence. Without
/// visibility into other users' descriptors inactivity is unknown.
pub(crate) fn recording_active() -> Option<bool> {
    let devices = parse_sndstat(&std::fs::read_to_string("/dev/sndstat").ok()?);
    if devices.is_empty() {
        return None;
    }
    let paths: Vec<_> = devices
        .iter()
        .filter(|d| d.has_rec)
        .map(|d| format!("/dev/dsp{}", d.unit))
        .collect();
    if paths.is_empty() {
        return Some(false);
    }
    let args: Vec<_> = paths.iter().map(String::as_str).collect();
    let output = run_cmd_capture("/usr/bin/fstat", &args, PROBE_TIMEOUT).ok()?;
    if !output.success {
        return None;
    }
    let text = output.stdout_string();
    let mut lines = text.lines();
    if !lines.next()?.contains("R/W NAME") {
        return None;
    }
    for line in lines {
        let mut fields = line.split_whitespace().rev();
        let name = fields.next()?;
        if !args.contains(&name) {
            return None;
        }
        if fields.next()?.contains('r') {
            return Some(true);
        }
    }
    let uid = run_cmd_capture("/usr/bin/id", &["-u"], PROBE_TIMEOUT).ok()?;
    (uid.success && uid.stdout_string().trim() == "0").then_some(false)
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
            "system.audio.inventory",
            "no OSS `pcm*` audio devices reported by `/dev/sndstat` on this FreeBSD host",
        ));
    }
    read_live_oss_audio_devices().map_err(S2Error::Adapter)
}

#[cfg(test)]
mod tests;
