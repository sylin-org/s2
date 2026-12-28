pub mod capture;
pub mod devices;

use crate::audio::devices::{
    default_device, find_audio_device, read_audio_devices_for_backend, read_audio_devices_pactl,
    read_audio_devices_wpctl,
};
use crate::capabilities::capability_unavailable;
use crate::command::{CMD_TIMEOUT, run_cmd_capture};
use crate::probe::{AudioBackend, CachedProbe, LinuxNamespaceProbe, resolve_probe};
use s2_engine::S2Error;
use s2_spec::{
    AudioDeviceRecord, AudioDirection, NamespaceAccess, NamespaceKind, NamespacePath,
    NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity, NamespaceValue,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;

// Playback monitors also run during loopback playback, so exclude them.
pub(crate) fn recording_active(sources: &str) -> Option<bool> {
    for line in sources.lines().filter(|line| !line.trim().is_empty()) {
        let mut fields = line.split_whitespace();
        let name = fields.nth(1)?;
        if name.ends_with(".monitor") {
            continue;
        }
        match fields.next_back()? {
            "RUNNING" => return Some(true),
            "IDLE" | "SUSPENDED" => {}
            _ => return None,
        }
    }
    Some(false)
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
            "system.audio.inventory",
            "no reachable PipeWire or PulseAudio server with active endpoints on this host",
        )),
        AudioBackend::PulsePactl => read_audio_devices_pactl().map_err(S2Error::Adapter),
        AudioBackend::WirePlumber => read_audio_devices_wpctl().map_err(S2Error::Adapter),
    }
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

pub(crate) fn get_audio_device_item(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
    col: &str,
    item_key: &str,
) -> Result<NamespaceReadReport, S2Error> {
    let devices = read_audio_devices_for_backend(probe, host, &path.canonical)?;
    let dir = match col {
        "system.audio.playback" => Some(AudioDirection::Playback),
        "system.audio.recording" => Some(AudioDirection::Recording),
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

pub(crate) fn get_audio_namespace(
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
        "system.audio.playback.volume" => {
            let dev = playback.ok_or_else(|| {
                S2Error::Adapter("no default playback audio device available".into())
            })?;
            Ok(NamespaceReadReport {
                namespace: "system.audio.playback.volume".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Float { value: dev.volume },
            })
        }
        "system.audio.playback.muted" => {
            let dev = playback.ok_or_else(|| {
                S2Error::Adapter("no default playback audio device available".into())
            })?;
            Ok(NamespaceReadReport {
                namespace: "system.audio.playback.muted".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Bool { value: dev.muted },
            })
        }
        "system.audio.playback.default" => Ok(NamespaceReadReport {
            namespace: "system.audio.playback.default".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::String {
                value: playback.map_or_else(String::new, |d| d.id.clone()),
            },
        }),
        "system.audio.recording.default" => Ok(NamespaceReadReport {
            namespace: "system.audio.recording.default".into(),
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
                    if dry_run {
                        "Dry-run plan: would set"
                    } else {
                        "Set"
                    },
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
                    if dry_run {
                        "Dry-run plan: would set"
                    } else {
                        "Set"
                    },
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
            hint: format!(
                "Try `s2 set {}/{}.volume 0.5`.",
                path.collection
                    .as_deref()
                    .unwrap_or("system.audio.playback"),
                dev.id
            ),
        }),
    }
}

pub(crate) fn set_audio_device_item(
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
        "system.audio.playback" => Some(AudioDirection::Playback),
        "system.audio.recording" => Some(AudioDirection::Recording),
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

pub(crate) fn set_audio_namespace(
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
        "system.audio.playback.volume" => {
            let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing float level for `system.audio.playback.volume`".into(),
                hint: "Example: `s2 set audio.volume 0.5` or `s2 set audio.volume 50%`".into(),
            })?;
            let level = parse_volume_token("system.audio.playback.volume", raw_val)?;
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
                    namespace: "system.audio.playback.volume".into(),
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
                    inspect_cmd: Some("s2 get system.audio.playback.volume".into()),
                });
            }
            Ok(NamespaceReceipt {
                namespace: "system.audio.playback.volume".into(),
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
                inspect_cmd: Some("s2 get system.audio.playback.volume".into()),
            })
        }
        "system.audio.playback.muted" => {
            let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing boolean for `system.audio.playback.muted`".into(),
                hint: "Example: `s2 set audio.muted true` or `s2 set audio.muted toggle`".into(),
            })?;
            let prev = read_audio_devices_for_backend(probe, host, &path.canonical)
                .ok()
                .and_then(|devs| default_device(&devs, AudioDirection::Playback).map(|d| d.muted));
            let muted = parse_mute_token(
                "system.audio.playback.muted",
                raw_val,
                prev.unwrap_or(false),
            )?;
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
                    vec!["set-sink-mute".into(), "@DEFAULT_SINK@".into(), flag.into()],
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
                    namespace: "system.audio.playback.muted".into(),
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
                    inspect_cmd: Some("s2 get system.audio.playback.muted".into()),
                });
            }
            Ok(NamespaceReceipt {
                namespace: "system.audio.playback.muted".into(),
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
                inspect_cmd: Some("s2 get system.audio.playback.muted".into()),
            })
        }
        "system.audio.playback.default" | "system.audio.recording.default" => {
            let is_playback = path.canonical == "system.audio.playback.default";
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
                        domain: format!("system.audio.{}.inventory", dir.as_str()),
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
                AudioBackend::WirePlumber => {
                    ("wpctl", vec!["set-default".into(), resolved_native.clone()])
                }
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

#[cfg(test)]
mod tests;
