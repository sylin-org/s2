use crate::capabilities::capability_unavailable;
use crate::command::PROBE_TIMEOUT;
use crate::probe::{AudioBackend, LinuxNamespaceProbe};
use s2_engine::S2Error;
use s2_spec::{AudioChannelLayout, AudioDeviceRecord, AudioDirection};
use std::collections::{BTreeSet, HashMap};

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
        let is_default =
            !defaults.default_sink.is_empty() && block.native_id == defaults.default_sink;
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
        let is_default =
            !defaults.default_source.is_empty() && block.native_id == defaults.default_source;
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

pub(crate) fn read_audio_devices_pactl(
    session: &super::session::Session,
) -> Result<Vec<AudioDeviceRecord>, String> {
    let info_out = session.run("pactl", &["info"], PROBE_TIMEOUT)?;
    if !info_out.success {
        return Err(format!(
            "pactl info failed: {}",
            String::from_utf8_lossy(&info_out.stderr).trim()
        ));
    }
    let sinks_out = session.run("pactl", &["list", "sinks"], PROBE_TIMEOUT)?;
    if !sinks_out.success {
        return Err(format!(
            "pactl list sinks failed: {}",
            String::from_utf8_lossy(&sinks_out.stderr).trim()
        ));
    }
    let sources_out = session.run("pactl", &["list", "sources"], PROBE_TIMEOUT)?;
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

pub(crate) fn read_audio_devices_wpctl(
    session: &super::session::Session,
) -> Result<Vec<AudioDeviceRecord>, String> {
    let status_out = session.run("wpctl", &["status"], PROBE_TIMEOUT)?;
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

pub(crate) fn read_audio_devices_for_backend(
    probe: &LinuxNamespaceProbe,
    host: &str,
    ns: &str,
) -> Result<Vec<AudioDeviceRecord>, S2Error> {
    match probe.audio {
        AudioBackend::None => Err(capability_unavailable(
            probe,
            host,
            ns,
            probe.session.unavailable_reason(),
        )),
        AudioBackend::PulsePactl => {
            read_audio_devices_pactl(&probe.session).map_err(S2Error::Adapter)
        }
        AudioBackend::WirePlumber => {
            read_audio_devices_wpctl(&probe.session).map_err(S2Error::Adapter)
        }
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

pub(crate) fn default_device(
    devices: &[AudioDeviceRecord],
    direction: AudioDirection,
) -> Option<&AudioDeviceRecord> {
    devices
        .iter()
        .find(|d| d.direction == direction && d.is_default)
        .or_else(|| devices.iter().find(|d| d.direction == direction))
}
