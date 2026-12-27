use super::*;

/// Parses a domain-relative watch query string (e.g. from Web `/api/watch/<domain>?q=...`).
pub fn parse_watch_query_str(domain: ResourcePath, query_str: &str) -> Result<WatchSpec, S2Error> {
    let rest = tokenize_command_str(query_str)?;
    parse_watch_clauses(domain, &rest)
}

pub(super) fn parse_watch_command(tail: &[String]) -> Result<S2Command, S2Error> {
    let Some(dom_tok) = tail.first() else {
        return Err(S2Error::Parse {
            message: "`watch` requires a target domain or stream namespace".into(),
            hint: "Try `s2 watch system.service.inventory take 5 within 10s`, `s2 watch audio.playback.spectrum bins=24`, or `s2 watch playback.samples as wav`.".into(),
        });
    };
    #[cfg(feature = "media")]
    if should_parse_as_media_pipeline(tail) {
        return parse_media_pipeline_tokens(tail).map(S2Command::Watch);
    }
    let ns_path = parse_namespace_path(dom_tok)?;
    if let Some(domain) = ResourcePath::resolve(
        ns_path
            .collection
            .as_deref()
            .map(|r| format!("{r}.inventory"))
            .as_deref()
            .unwrap_or(&ns_path.canonical),
    ) && domain.node().keyed_watch
        && ns_path.member.is_none()
    {
        let mut spec = parse_watch_clauses(domain, &tail[1..])?;
        spec.point_key = ns_path.item_key;
        return Ok(S2Command::Watch(spec));
    }
    if let Some((device_key, direction)) = resolve_spectrum_watch_target(&ns_path)? {
        return parse_spectrum_watch_clauses(device_key, direction, &tail[1..])
            .map(S2Command::Watch);
    }
    if let Some((monitor_key, is_preview)) = resolve_display_watch_target(&ns_path) {
        return parse_display_watch_clauses(monitor_key, is_preview, &tail[1..])
            .map(S2Command::Watch);
    }
    if let Some(console_target) = resolve_console_watch_target(&ns_path) {
        return parse_console_watch_clauses(console_target, &tail[1..]).map(S2Command::Watch);
    }
    if let Some(ns_target) = resolve_namespace_watch_target(&ns_path) {
        return parse_namespace_watch_clauses(ns_target, &tail[1..]).map(S2Command::Watch);
    }
    Err(S2Error::Query {
        domain: ns_path.canonical,
        message: "Resource does not support watch".into(),
        hint: "Try `watch service.inventory`.".into(),
    })
}
/// Parses a spectrum watch query string for a spectrum namespace target (e.g. from Web `/api/watch`).
pub fn parse_spectrum_watch_query_str(
    target_path: &str,
    query_str: &str,
) -> Result<WatchSpec, S2Error> {
    let ns_path = parse_namespace_path(target_path)?;
    let Some((device_key, direction)) = resolve_spectrum_watch_target(&ns_path)? else {
        return Err(S2Error::Query {
            domain: ns_path.canonical,
            message: "target namespace is not an audio spectrum stream".into(),
            hint: "Use `audio.playback.spectrum`, `playback/<id>.spectrum`, or `recording/<id>.spectrum`.".into(),
        });
    };
    let tokens = tokenize_command_str(query_str)?;
    parse_spectrum_watch_clauses(device_key, direction, &tokens)
}

pub(super) fn resolve_spectrum_watch_target(
    path: &NamespacePath,
) -> Result<Option<(Option<String>, AudioDirection)>, S2Error> {
    if let Some(node) = Catalog::resolve(path) {
        match node.path {
            "system.audio.playback.spectrum" => {
                return Ok(Some((path.item_key.clone(), AudioDirection::Playback)));
            }
            "system.audio.recording.spectrum" => {
                return Ok(Some((path.item_key.clone(), AudioDirection::Recording)));
            }
            _ => {}
        }
    }
    Ok(None)
}
fn parse_spectrum_bins_value(raw: &str) -> Result<u8, S2Error> {
    let parsed: u8 = raw.trim().parse().map_err(|_| S2Error::Parse {
        message: format!("invalid spectrum `bins` value `{raw}`"),
        hint: "Supported bin counts: 3, 8, 16, 24, 32 (e.g. `bins=24`).".into(),
    })?;
    SpectrumOptions::validate_bins(parsed).map_err(|message| S2Error::Parse {
        message,
        hint: "Supported bin counts: 3, 8, 16, 24, 32 (e.g. `bins=24`).".into(),
    })
}

fn parse_spectrum_layout_value(raw: &str) -> Result<AudioChannelLayout, S2Error> {
    AudioChannelLayout::parse_str(raw).map_err(|message| S2Error::Parse {
        message,
        hint: "Supported layouts: mono, stereo, quad, 5.1, 7.1, native (e.g. `layout=stereo`)."
            .into(),
    })
}

pub(super) fn parse_spectrum_watch_clauses(
    device_key: Option<String>,
    direction: AudioDirection,
    tokens: &[String],
) -> Result<WatchSpec, S2Error> {
    let (decoded, extra_select) = decode_with_extra_select(
        "system.audio.playback.spectrum",
        AudioSpectrumFrame::schema(),
        tokens,
        &["bands", "channels"],
    )?;
    reject_disallowed_clauses(
        &decoded,
        &[
            "bins",
            "layout",
            "channels",
            "every",
            "within",
            "changes_only",
            "as",
        ],
    )?;

    let mut options = SpectrumOptions::default();
    if let Some(raw_bins) = decoded.clauses.value("bins") {
        options.bins = parse_spectrum_bins_value(raw_bins)?;
    }
    if let Some(raw_layout) = decoded
        .clauses
        .value("layout")
        .or_else(|| decoded.clauses.value("channels"))
    {
        options.layout = parse_spectrum_layout_value(raw_layout)?;
    }

    let interval = match decoded.clauses.value("every") {
        Some(raw) => parse_duration(raw)?,
        None => default_spectrum_interval(),
    };
    let within = match decoded.clauses.value("within") {
        Some(raw) => Some(parse_duration(raw)?),
        None => None,
    };
    let output_format = parse_as_clause(&decoded)?;

    let mut wire_query = decoded.query.clone();
    let take = wire_query.take.take();
    merge_extra_select(&mut wire_query.select, extra_select);

    Ok(WatchSpec {
        temporal: None,
        domain: ResourcePath::resolve(if direction == AudioDirection::Recording {
            "recording.spectrum"
        } else {
            "playback.spectrum"
        })
        .expect("validated watch target"),
        point_key: None,
        wire_query,
        take,
        within,
        interval,
        no_initial: decoded.clauses.has_flag("changes_only"),
        spectrum: Some(SpectrumWatchTarget {
            device_key,
            direction,
            options,
        }),
        display: None,
        namespace: None,
        console: None,
        #[cfg(feature = "media")]
        pipeline: None,
        output_format,
    })
}

/// Parses a display watch query string for a display namespace target (e.g. from Web `/api/watch`).
pub fn parse_display_watch_query_str(
    target_path: &str,
    query_str: &str,
) -> Result<WatchSpec, S2Error> {
    let ns_path = parse_namespace_path(target_path)?;
    let Some((monitor_key, is_preview)) = resolve_display_watch_target(&ns_path) else {
        return Err(S2Error::Query {
            domain: ns_path.canonical,
            message: "target namespace is not a display capture stream".into(),
            hint: "Use `display.capture`, `display.capture/<id>`, `display.capture`, `display.preview`, or `display/<id>.capture|preview`.".into(),
        });
    };
    let tokens = tokenize_command_str(query_str)?;
    parse_display_watch_clauses(monitor_key, is_preview, &tokens)
}

pub(super) fn resolve_display_watch_target(path: &NamespacePath) -> Option<(Option<String>, bool)> {
    path.display_capture_target()
        .map(|(monitor_key, is_preview)| (monitor_key.map(str::to_owned), is_preview))
}

pub(super) fn parse_display_width_value(raw: &str) -> Result<u32, S2Error> {
    let parsed: u32 = raw.trim().parse().map_err(|_| S2Error::Parse {
        message: format!("invalid display `width` value `{raw}`"),
        hint: "Specify an integer width between 32 and 3840 pixels (e.g. `width=320`).".into(),
    })?;
    DisplayCaptureOptions::validate_width(parsed).map_err(|message| S2Error::Parse {
        message,
        hint: "Specify an integer width between 32 and 3840 pixels (e.g. `width=320`).".into(),
    })
}

pub(super) fn parse_display_mode_value(raw: &str) -> Result<DisplayColorMode, S2Error> {
    DisplayColorMode::parse_str(raw).map_err(|message| S2Error::Parse {
        message,
        hint: "Supported modes: rgb | gray (e.g. `mode=rgb`, `mode=gray`).".into(),
    })
}

pub(super) fn parse_display_compression_value(raw: &str) -> Result<DisplayCompression, S2Error> {
    DisplayCompression::parse_str(raw).map_err(|message| S2Error::Parse {
        message,
        hint: "Supported compression: auto | lossless | lossy | none (e.g. `compression=auto`)."
            .into(),
    })
}

pub(super) fn parse_display_watch_clauses(
    monitor_key: Option<String>,
    is_preview: bool,
    tokens: &[String],
) -> Result<WatchSpec, S2Error> {
    let (decoded, extra_select) = decode_with_extra_select(
        "system.display.capture",
        DisplayPreviewFrame::schema(),
        tokens,
        &["data_b64"],
    )?;
    reject_disallowed_clauses(
        &decoded,
        &[
            "width",
            "mode",
            "compression",
            "every",
            "within",
            "changes_only",
            "as",
        ],
    )?;

    let mut options = if is_preview {
        DisplayCaptureOptions::preview()
    } else {
        DisplayCaptureOptions::stream_default()
    };
    if let Some(raw_w) = decoded.clauses.value("width") {
        options.width = Some(parse_display_width_value(raw_w)?);
    }
    if let Some(raw_m) = decoded.clauses.value("mode") {
        options.mode = parse_display_mode_value(raw_m)?;
    }
    if let Some(raw_c) = decoded.clauses.value("compression") {
        options.compression = parse_display_compression_value(raw_c)?;
    }

    let interval = match decoded.clauses.value("every") {
        Some(raw) => parse_duration(raw)?,
        None => default_display_watch_interval(),
    };
    let within = match decoded.clauses.value("within") {
        Some(raw) => Some(parse_duration(raw)?),
        None => None,
    };
    let output_format = parse_as_clause(&decoded)?;

    let mut wire_query = decoded.query.clone();
    let take = wire_query.take.take();
    merge_extra_select(&mut wire_query.select, extra_select);

    Ok(WatchSpec {
        temporal: None,
        domain: ResourcePath::resolve(if is_preview {
            "display.preview"
        } else {
            "display.capture"
        })
        .expect("validated watch target"),
        point_key: None,
        wire_query,
        take,
        within,
        interval,
        no_initial: decoded.clauses.has_flag("changes_only"),
        spectrum: None,
        display: Some(DisplayWatchTarget {
            monitor_key,
            is_preview,
            options,
        }),
        namespace: None,
        console: None,
        #[cfg(feature = "media")]
        pipeline: None,
        output_format,
    })
}

/// Parses a watch query string for a virtual console target (`console`, `tty`, `console/tty1`,
/// `system.console`, `system.console/tty1`), e.g. from Web `/api/watch/console`.
pub fn parse_console_watch_query_str(
    target_path: &str,
    query_str: &str,
) -> Result<WatchSpec, S2Error> {
    let ns_path = parse_namespace_path(target_path)?;
    let Some(console_target) = resolve_console_watch_target(&ns_path) else {
        return Err(S2Error::Query {
            domain: ns_path.canonical,
            message: "target namespace is not a virtual console stream".into(),
            hint: "Use `console`, `tty`, `console/tty1`, or `system.console/<id>`.".into(),
        });
    };
    let tokens = tokenize_command_str(query_str)?;
    parse_console_watch_clauses(console_target, &tokens)
}

pub(super) fn resolve_console_watch_target(path: &NamespacePath) -> Option<ConsoleWatchTarget> {
    if Catalog::resolve(path).is_some_and(|n| n.path == "system.console.screen") {
        return Some(ConsoleWatchTarget {
            vt_key: path.item_key.clone(),
        });
    }
    None
}
pub(super) fn parse_console_watch_clauses(
    target: ConsoleWatchTarget,
    tokens: &[String],
) -> Result<WatchSpec, S2Error> {
    let mut interval = default_console_watch_interval();
    let mut within: Option<Duration> = None;
    let mut take: Option<usize> = None;
    let mut no_initial = false;
    let mut output_format: Option<S2OutputFormat> = None;
    let mut idx = 0usize;

    while idx < tokens.len() {
        let tok = &tokens[idx];
        let low = tok.to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "changes_only"
                | "--changes-only"
                | "changes-only"
                | "no_initial"
                | "--no-initial"
                | "no-initial"
        ) {
            no_initial = true;
            idx += 1;
        } else if matches!(low.as_str(), "every" | "--every" | "interval") {
            idx += 1;
            let val = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a duration value"),
                hint: "Example: `every 500ms` or `every 200ms`.".into(),
            })?;
            interval = parse_duration(val)?;
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("every=")
            .or_else(|| tok.strip_prefix("--every="))
            .or_else(|| tok.strip_prefix("interval="))
        {
            interval = parse_duration(val)?;
            idx += 1;
        } else if matches!(low.as_str(), "within" | "--within" | "timeout" | "for") {
            idx += 1;
            let val = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a duration value"),
                hint: "Example: `within 10s`.".into(),
            })?;
            within = Some(parse_duration(val)?);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("within=")
            .or_else(|| tok.strip_prefix("--within="))
            .or_else(|| tok.strip_prefix("timeout="))
        {
            within = Some(parse_duration(val)?);
            idx += 1;
        } else if matches!(low.as_str(), "take" | "limit" | "top") {
            idx += 1;
            let val = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires an integer frame limit"),
                hint: "Example: `take 5`.".into(),
            })?;
            let parsed = val.trim().parse::<usize>().map_err(|_| S2Error::Parse {
                message: format!("invalid `take` value `{val}`"),
                hint: "Specify a non-negative integer frame limit (e.g. `take 5`).".into(),
            })?;
            take = Some(parsed);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("take=")
            .or_else(|| tok.strip_prefix("limit="))
        {
            let parsed = val.trim().parse::<usize>().map_err(|_| S2Error::Parse {
                message: format!("invalid `take` value `{val}`"),
                hint: "Specify a non-negative integer frame limit (e.g. `take 5`).".into(),
            })?;
            take = Some(parsed);
            idx += 1;
        } else if matches!(low.as_str(), "as" | "--as" | "format") {
            idx += 1;
            let val = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires an output format"),
                hint: "Example: `as sse`, `as ndjson`, or `as cbor-seq`.".into(),
            })?;
            output_format = Some(S2OutputFormat::parse(val)?);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("as=")
            .or_else(|| tok.strip_prefix("--as="))
            .or_else(|| tok.strip_prefix("format="))
        {
            output_format = Some(S2OutputFormat::parse(val)?);
            idx += 1;
        } else {
            return Err(S2Error::Parse {
                message: format!(
                    "unexpected token `{tok}` for `watch {}`",
                    target.policy_namespace()
                ),
                hint: "Supported watch clauses: `every`, `within`, `take`, `changes_only`, `as <format>`.".into(),
            });
        }
    }

    Ok(WatchSpec {
        temporal: None,
        domain: ResourcePath::resolve("console.screen").expect("validated watch target"),
        point_key: None,
        wire_query: WireQuery::default(),
        take,
        within,
        interval,
        no_initial,
        spectrum: None,
        display: None,
        namespace: None,
        console: Some(target),
        #[cfg(feature = "media")]
        pipeline: None,
        output_format,
    })
}

/// Parses a watch query string for an OS-pushed Tier-0 capability namespace target
/// (`events`/`system.events`, `audio.inventory`, `display.inventory`, `appearance`, `clipboard`, and their fully qualified paths),
/// e.g. from Web `/api/watch/<namespace>?q=...`.
pub fn parse_namespace_watch_query_str(
    target: &str,
    query_str: &str,
) -> Result<WatchSpec, S2Error> {
    let ns_path = parse_namespace_path(target)?;
    let Some(ns_target) = resolve_namespace_watch_target(&ns_path) else {
        return Err(S2Error::Query {
            domain: ns_path.canonical,
            message: "target namespace is not a watchable state/topology namespace".into(),
            hint: "Watchable namespaces: `capability.transitions`, `events` (`system.events`), `audio.inventory`, `playback.inventory`, `recording.inventory`, `display.inventory`, `appearance`, `clipboard` (`clipboard.formats`).".into(),
        });
    };
    let tokens = tokenize_command_str(query_str)?;
    parse_namespace_watch_clauses(ns_target, &tokens)
}

pub(super) fn resolve_namespace_watch_target(path: &NamespacePath) -> Option<NamespaceWatchTarget> {
    if path.item_key.is_some() {
        return None;
    }
    let canonical = Catalog::lookup(&path.canonical)?.path;
    if !matches!(
        canonical,
        "system.power"
            | "system.capability.transitions"
            | "system.condition.inventory"
            | "system.events"
            | "system.audio.inventory"
            | "system.audio.playback.inventory"
            | "system.audio.recording.inventory"
            | "system.media.pipeline.inventory"
            | "system.display.inventory"
            | "system.console.inventory"
            | "system.appearance"
            | "system.clipboard"
            | "system.clipboard.formats"
            | "system.update"
            | "system.package.inventory"
            | "system.package.updates"
            | "system.package.suggestion.inventory"
            | "system.power.battery.inventory"
            | "system.thermal.readings"
            | "system.power.coverage"
            | "system.power.inhibitors"
            | "system.power.readiness"
            | "system.power.history"
            | "system.diagnostics"
            | "system.session.inventory"
            | "system.package.manager.inventory"
            | "system.power.wake_on_lan.inventory"
            | "system.power.wake_on_lan.cache"
    ) {
        return None;
    }
    Some(NamespaceWatchTarget {
        canonical: canonical.to_owned(),
    })
}

// Extract only temporal watch controls. Row expressions still go through
// the same hot codec and the same caller-scoped selection.
fn temporal_clauses(
    tokens: &[String],
    metrics: bool,
) -> Result<(Vec<String>, Option<crate::watch::Temporal>), S2Error> {
    use crate::watch::Temporal;
    let mut rest = tokens.to_vec();
    let mut temporal = None;
    let mut i = 0;
    let invalid = || S2Error::Parse {
        message: "Invalid temporal watch clause".into(),
        hint:
            "Use window 10m at_least 3 or watch system.metric.inventory where <condition> for 30s."
                .into(),
    };
    while i < rest.len() {
        let rate = rest[i].eq_ignore_ascii_case("window");
        let sustained = metrics
            && rest[i].eq_ignore_ascii_case("for")
            && rest.iter().any(|s| s.eq_ignore_ascii_case("where"));
        if (!rate && !sustained)
            || i > 0 && matches!(rest[i - 1].as_str(), "=" | "!=" | "==" | "contains")
        {
            i += 1;
            continue;
        }
        if temporal.is_some() {
            return Err(invalid());
        }
        let duration = parse_duration(rest.get(i + 1).ok_or_else(invalid)?)?;
        if duration.as_micros() == 0
            || duration.as_micros() > i64::MAX as u128
            || !duration.subsec_nanos().is_multiple_of(1000)
        {
            return Err(invalid());
        }
        rest.drain(i..i + 2);
        temporal = Some(if rate {
            let at_least = if rest
                .get(i)
                .is_some_and(|s| s.eq_ignore_ascii_case("at_least"))
            {
                let n = rest
                    .get(i + 1)
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|n| (1..=crate::transitions::WINDOW_CAP).contains(n))
                    .ok_or_else(invalid)?;
                rest.drain(i..i + 2);
                n
            } else {
                1
            };
            Temporal::Rate { duration, at_least }
        } else {
            Temporal::Sustained(duration)
        });
    }
    Ok((rest, temporal))
}

pub(super) fn parse_namespace_watch_clauses(
    target: NamespaceWatchTarget,
    tokens: &[String],
) -> Result<WatchSpec, S2Error> {
    let watch_schema = if target.canonical == "system.events" {
        Some(SystemEventRecord::schema())
    } else {
        target
            .codec_entity()
            .and_then(|name| crate::codec::s2_codec().codec().schema(name))
    };
    if let (Some(codec_entity), Some(schema)) = (target.codec_entity(), watch_schema) {
        let (rest, temporal) = if matches!(
            target.canonical.as_str(),
            "system.events" | crate::transitions::DOMAIN
        ) {
            temporal_clauses(tokens, false)?
        } else {
            (tokens.to_vec(), None)
        };
        let decoded = decode_with_s2_codec(codec_entity, schema, &rest)?;
        reject_disallowed_clauses(&decoded, &["every", "within", "changes_only", "as"])?;

        let interval = match decoded.clauses.value("every") {
            Some(raw) => parse_duration(raw)?,
            None if target.canonical == "system.capability.transitions" => {
                crate::transitions::DEFAULT_INTERVAL
            }
            None if target.canonical == "system.condition.inventory" => {
                std::time::Duration::from_secs(5)
            }
            None if target.canonical == "system.events" => default_system_events_interval(),
            None => default_watch_interval(),
        };
        let within = match decoded.clauses.value("within") {
            Some(raw) => Some(parse_duration(raw)?),
            None => None,
        };
        let output_format = parse_as_clause(&decoded)?;

        let mut wire_query = decoded.query.clone();
        let take = wire_query.take.take();

        return Ok(WatchSpec {
            temporal,
            domain: ResourcePath::resolve(&target.canonical).expect("validated watch target"),
            point_key: None,
            wire_query,
            take,
            within,
            interval,
            no_initial: decoded.clauses.has_flag("changes_only"),
            spectrum: None,
            display: None,
            namespace: Some(target),
            console: None,
            #[cfg(feature = "media")]
            pipeline: None,
            output_format,
        });
    }

    // Schema-less subtree namespace (e.g. `system.appearance`): parse watch control clauses
    // and optional `select`, keeping `WireQuery` empty when no projection is requested.
    let mut interval = default_watch_interval();
    let mut within: Option<Duration> = None;
    let mut take: Option<usize> = None;
    let mut no_initial = false;
    let mut output_format: Option<S2OutputFormat> = None;
    let mut select_fields: Option<Vec<String>> = None;
    let mut idx = 0usize;

    while idx < tokens.len() {
        let tok = &tokens[idx];
        let low = tok.to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "changes_only"
                | "--changes-only"
                | "changes-only"
                | "no_initial"
                | "--no-initial"
                | "no-initial"
        ) {
            no_initial = true;
            idx += 1;
        } else if matches!(low.as_str(), "every" | "--every" | "interval") {
            idx += 1;
            let val = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a duration value"),
                hint: "Example: `every 500ms` or `every 2s`.".into(),
            })?;
            interval = parse_duration(val)?;
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("every=")
            .or_else(|| tok.strip_prefix("--every="))
            .or_else(|| tok.strip_prefix("interval="))
        {
            interval = parse_duration(val)?;
            idx += 1;
        } else if matches!(low.as_str(), "within" | "--within" | "timeout" | "for") {
            idx += 1;
            let val = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a duration value"),
                hint: "Example: `within 10s`.".into(),
            })?;
            within = Some(parse_duration(val)?);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("within=")
            .or_else(|| tok.strip_prefix("--within="))
            .or_else(|| tok.strip_prefix("timeout="))
        {
            within = Some(parse_duration(val)?);
            idx += 1;
        } else if matches!(low.as_str(), "take" | "limit" | "top") {
            idx += 1;
            let val = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires an integer event limit"),
                hint: "Example: `take 5`.".into(),
            })?;
            let parsed = val.trim().parse::<usize>().map_err(|_| S2Error::Parse {
                message: format!("invalid `take` value `{val}`"),
                hint: "Specify a non-negative integer event limit (e.g. `take 5`).".into(),
            })?;
            take = Some(parsed);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("take=")
            .or_else(|| tok.strip_prefix("limit="))
        {
            let parsed = val.trim().parse::<usize>().map_err(|_| S2Error::Parse {
                message: format!("invalid `take` value `{val}`"),
                hint: "Specify a non-negative integer event limit (e.g. `take 5`).".into(),
            })?;
            take = Some(parsed);
            idx += 1;
        } else if matches!(low.as_str(), "as" | "--as" | "format") {
            idx += 1;
            let val = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires an output format"),
                hint: "Example: `as sse`, `as ndjson`, or `as cbor-seq`.".into(),
            })?;
            output_format = Some(S2OutputFormat::parse(val)?);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("as=")
            .or_else(|| tok.strip_prefix("--as="))
            .or_else(|| tok.strip_prefix("format="))
        {
            output_format = Some(S2OutputFormat::parse(val)?);
            idx += 1;
        } else if matches!(low.as_str(), "select" | "fields") {
            idx += 1;
            let mut fields = Vec::new();
            while idx < tokens.len() && !is_watch_clause_keyword(&tokens[idx]) {
                for piece in tokens[idx].split(',') {
                    let trimmed = piece.trim();
                    if !trimmed.is_empty() {
                        fields.push(trimmed.to_owned());
                    }
                }
                idx += 1;
            }
            if fields.is_empty() {
                return Err(S2Error::Parse {
                    message: format!("`{tok}` requires at least one field name"),
                    hint: "Example: `select theme,background.color`.".into(),
                });
            }
            select_fields = Some(fields);
        } else if low == "where" {
            return Err(S2Error::Query {
                domain: target.canonical.clone(),
                message: format!(
                    "`where` filters are not supported on subtree namespace `{}`",
                    target.canonical
                ),
                hint: "Use `every`, `within`, `take`, `changes_only`, `select`, or `as <format>`."
                    .into(),
            });
        } else {
            return Err(S2Error::Parse {
                message: format!("unexpected token `{tok}` for `watch {}`", target.canonical),
                hint: "Supported watch clauses: `every`, `within`, `take`, `changes_only`, `select`, `as <format>`.".into(),
            });
        }
    }

    let wire_query = WireQuery {
        select: select_fields,
        ..WireQuery::default()
    };

    Ok(WatchSpec {
        temporal: None,
        domain: ResourcePath::resolve(&target.canonical).expect("validated watch target"),
        point_key: None,
        wire_query,
        take,
        within,
        interval,
        no_initial,
        spectrum: None,
        display: None,
        namespace: Some(target),
        console: None,
        #[cfg(feature = "media")]
        pipeline: None,
        output_format,
    })
}

fn ensure_watchable_domain(domain: ResourcePath) -> Result<&'static Schema, S2Error> {
    schema_for_domain(domain).ok_or_else(|| S2Error::Query {
        domain: domain.name().to_owned(),
        message: format!("domain `{}` does not support `watch` streams", domain.name()),
        hint: "Watchable domains: lan, services, processes, sockets, memory, storage, devices, metrics."
            .into(),
    })
}

pub(super) fn parse_watch_clauses(
    domain: ResourcePath,
    tokens: &[String],
) -> Result<WatchSpec, S2Error> {
    let schema = ensure_watchable_domain(domain)?;
    let (tokens, temporal) = temporal_clauses(tokens, domain == ResourcePath::METRIC_INVENTORY)?;
    let domain_name = domain.name();

    let point_key = None;
    let decoded = decode_with_s2_codec(domain_name, schema, &tokens)?;
    reject_disallowed_clauses(&decoded, &["every", "within", "changes_only", "as"])?;

    let interval = match decoded.clauses.value("every") {
        Some(raw) => parse_duration(raw)?,
        None => default_watch_interval(),
    };
    let within = match decoded.clauses.value("within") {
        Some(raw) => Some(parse_duration(raw)?),
        None => None,
    };
    let output_format = parse_as_clause(&decoded)?;

    let mut wire_query = decoded.query.clone();
    let take = wire_query.take.take();

    Ok(WatchSpec {
        temporal,
        domain,
        point_key,
        wire_query,
        take,
        within,
        interval,
        no_initial: decoded.clauses.has_flag("changes_only"),
        spectrum: None,
        display: None,
        namespace: None,
        console: None,
        #[cfg(feature = "media")]
        pipeline: None,
        output_format,
    })
}

// ============================================================================
// Hot `s2_codec()` Bridge & Lightweight S² Shell-Sugar Normalizer
// ============================================================================

/// Extra non-scalar fields allowed in `select` (e.g. `bands`/`channels` on `audio.playback.spectrum`,
/// `data_b64` on `display.capture`) extracted before delegating to `s2_codec()`.
struct ExtraSelectPlan {
    fields: Vec<(usize, String)>,
    only_extras: bool,
}

fn decode_with_extra_select(
    entity: &str,
    schema: &'static Schema,
    tokens: &[String],
    extra_allowed: &[&str],
) -> Result<(Arc<DecodedQuery>, Option<ExtraSelectPlan>), S2Error> {
    let mut cleaned = Vec::with_capacity(tokens.len());
    let mut extracted: Vec<(usize, String)> = Vec::new();
    let mut select_only_extras = false;
    let mut idx = 0usize;

    while idx < tokens.len() {
        let low = tokens[idx].to_ascii_lowercase();
        if matches!(low.as_str(), "select" | "fields") {
            let kw_tok = tokens[idx].clone();
            idx += 1;
            let mut scalar_fields: Vec<String> = Vec::new();
            let mut pos_in_select = 0usize;

            while idx < tokens.len() && !is_query_clause_keyword(&tokens[idx]) {
                for piece in tokens[idx].split(',') {
                    let trimmed = piece.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Some(&matched) = extra_allowed
                        .iter()
                        .find(|&&f| f.eq_ignore_ascii_case(trimmed))
                    {
                        extracted.push((pos_in_select, matched.to_owned()));
                    } else {
                        scalar_fields.push(trimmed.to_owned());
                    }
                    pos_in_select += 1;
                }
                idx += 1;
            }

            if !scalar_fields.is_empty() {
                cleaned.push(kw_tok);
                cleaned.push(scalar_fields.join(","));
            } else if !extracted.is_empty() {
                select_only_extras = true;
            } else {
                // Keep empty `select` so `s2_codec()` reports the standard syntax error.
                cleaned.push(kw_tok);
            }
        } else {
            cleaned.push(tokens[idx].clone());
            idx += 1;
        }
    }

    let decoded = decode_with_s2_codec(entity, schema, &cleaned)?;
    let extra_info = if extracted.is_empty() {
        None
    } else {
        Some(ExtraSelectPlan {
            fields: extracted,
            only_extras: select_only_extras,
        })
    };
    Ok((decoded, extra_info))
}

fn merge_extra_select(select: &mut Option<Vec<String>>, extra: Option<ExtraSelectPlan>) {
    let Some(plan) = extra else {
        return;
    };
    let mut merged = if plan.only_extras {
        Vec::new()
    } else {
        select.take().unwrap_or_default()
    };
    for (pos, field) in plan.fields {
        if !merged.contains(&field) {
            let insert_at = pos.min(merged.len());
            merged.insert(insert_at, field);
        }
    }
    *select = Some(merged);
}

// ============================================================================
// Typed Multi-Track Media Pipeline Parser (`+` / `and` / `file://` / `wav` / `mp4`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileSourceKind {
    Image,
    VideoMedia,
    AudioMedia,
}

fn classify_file_extension(ext: &str) -> Option<FileSourceKind> {
    match ext {
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "ts" | "mts" | "flv" | "wmv" | "ogv" => {
            Some(FileSourceKind::VideoMedia)
        }
        "wav" | "wave" | "mp3" | "flac" | "ogg" | "opus" | "m4a" | "aac" | "wma" | "aiff" => {
            Some(FileSourceKind::AudioMedia)
        }
        "png" | "jpg" | "jpeg" | "ppm" | "bmp" | "webp" | "gif" | "tif" | "tiff" => {
            Some(FileSourceKind::Image)
        }
        _ => None,
    }
}

fn classify_file_source(tok: &str) -> Option<FileSourceKind> {
    let trimmed = tok.trim();
    if trimmed.is_empty() {
        return None;
    }
    let low = trimmed.to_ascii_lowercase();
    let has_path_prefix = low.starts_with("file://")
        || low.starts_with("file:\\\\")
        || trimmed.starts_with("./")
        || trimmed.starts_with(".\\")
        || trimmed.starts_with("../")
        || trimmed.starts_with("..\\")
        || trimmed.starts_with('/')
        || {
            let bytes = trimmed.as_bytes();
            bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
        };

    let filename = low.rsplit(['/', '\\']).next().unwrap_or(low.as_str());
    let ext_kind = filename
        .rsplit_once('.')
        .and_then(|(_, ext)| classify_file_extension(ext));

    if has_path_prefix {
        Some(ext_kind.unwrap_or(FileSourceKind::Image))
    } else {
        ext_kind
    }
}

/// Returns `true` when `tok` looks like a local image/media file path or `file://` URI.
pub fn is_file_image_token(tok: &str) -> bool {
    classify_file_source(tok).is_some()
}

#[cfg(feature = "media")]
#[path = "pipeline_parse.rs"]
mod pipeline_parse;
#[cfg(feature = "media")]
pub use pipeline_parse::parse_pipeline_query_str;
#[cfg(feature = "media")]
use pipeline_parse::{parse_media_pipeline_tokens, should_parse_as_media_pipeline};
