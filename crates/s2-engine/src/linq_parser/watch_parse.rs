use super::*;

/// Parses a domain-relative watch query string (e.g. from Web `/api/watch/<domain>?q=...`).
pub fn parse_watch_query_str(
    domain: CanonicalDomain,
    query_str: &str,
) -> Result<WatchSpec, S2Error> {
    let rest = tokenize_command_str(query_str)?;
    let watch_tail = strip_lan_cards_subnoun(domain, &rest);
    parse_watch_clauses(domain, watch_tail)
}

pub(super) fn parse_watch_command(tail: &[String]) -> Result<S2Command, S2Error> {
    let Some(dom_tok) = tail.first() else {
        return Err(S2Error::Parse {
            message: "`watch` requires a target domain or stream namespace".into(),
            hint: "Try `s2 watch services take 5 within 10s`, `s2 watch audio.spectrum bins=24`, or `s2 watch audio as wav`.".into(),
        });
    };
    if should_parse_as_media_pipeline(tail) {
        return parse_media_pipeline_tokens(tail).map(S2Command::Watch);
    }
    if looks_like_namespace_token(dom_tok) {
        let ns_path = parse_namespace_path(dom_tok)?;
        if let Some(domain)=crate::resources::core(&ns_path.canonical){
            return parse_watch_clauses(domain,&tail[1..]).map(S2Command::Watch);
        }
        if !dom_tok.contains(['.','/','[']) && let Some(d)=CanonicalDomain::parse(dom_tok)
            && schema_for_domain(d).is_some() {
            return parse_watch_clauses(d,&tail[1..]).map(S2Command::Watch);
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
            return parse_console_watch_clauses(console_target, &tail[1..])
                .map(S2Command::Watch);
        }
        if let Some(ns_target) = resolve_namespace_watch_target(&ns_path) {
            return parse_namespace_watch_clauses(ns_target, &tail[1..])
                .map(S2Command::Watch);
        }
        return Err(S2Error::Query {
            domain: ns_path.canonical.clone(),
            message: format!("namespace `{}` does not support `watch` streams", ns_path.canonical),
            hint: "Streamable namespaces: `capability.transitions`, `events` (`system.events`), `console` (`system.console`, `console/tty1`), `audio.devices`, `audio.spectrum`, `display.monitors`, `screen.capture` (`display.capture`), `screen.preview` (`display.preview`), `appearance`, `clipboard`.".into(),
        });
    }
    let domain = CanonicalDomain::parse(dom_tok).ok_or_else(|| S2Error::UnknownDomain {
        requested: dom_tok.clone(),
    })?;
    let watch_tail = strip_lan_cards_subnoun(domain, &tail[1..]);
    parse_watch_clauses(domain, watch_tail).map(S2Command::Watch)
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
            hint: "Use `audio.spectrum`, `audio.devices.playback/<id>.spectrum`, or `audio.devices.recording/<id>.spectrum`.".into(),
        });
    };
    let tokens = tokenize_command_str(query_str)?;
    parse_spectrum_watch_clauses(device_key, direction, &tokens)
}

pub(super) fn resolve_spectrum_watch_target(
    path: &NamespacePath,
) -> Result<Option<(Option<String>, AudioDirection)>, S2Error> {
    if let Some(node)=s2_spec::manifest::resolve(path){
        match node.path {
            "system.audio.playback.spectrum"=>return Ok(Some((path.item_key.clone(), AudioDirection::Playback))),
            "system.audio.recording.spectrum"=>return Ok(Some((path.item_key.clone(), AudioDirection::Recording))),
            _=>{}
        }
    }
    if path.item_key.is_none() && path.canonical == "system.audio.spectrum" {
        return Ok(Some((None, AudioDirection::Playback)));
    }
    if let (Some(col), Some(item_key), Some(member)) =
        (&path.collection, &path.item_key, &path.member)
        && member == "spectrum"
    {
        return match col.as_str() {
            "system.audio.devices.playback" | "system.audio.devices" => {
                Ok(Some((Some(item_key.clone()), AudioDirection::Playback)))
            }
            "system.audio.devices.recording" => {
                Ok(Some((Some(item_key.clone()), AudioDirection::Recording)))
            }
            _ => Ok(None),
        };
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
        hint: "Supported layouts: mono, stereo, quad, 5.1, 7.1, native (e.g. `layout=stereo`).".into(),
    })
}

pub(super) fn parse_spectrum_watch_clauses(
    device_key: Option<String>,
    direction: AudioDirection,
    tokens: &[String],
) -> Result<WatchSpec, S2Error> {
    let (decoded, extra_select) = decode_with_extra_select(
        "audio.spectrum",
        AudioSpectrumFrame::schema(),
        tokens,
        &["bands", "channels"],
    )?;
    reject_disallowed_clauses(
        &decoded,
        &["bins", "layout", "channels", "every", "within", "changes_only", "as"],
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
        domain: CanonicalDomain::Capabilities,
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
            hint: "Use `screen.capture`, `screen.capture/<id>`, `display.capture`, `display.preview`, or `display.monitors/<id>.capture|preview`.".into(),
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
        "display.capture",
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
        domain: CanonicalDomain::Capabilities,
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
    if s2_spec::manifest::resolve(path).is_some_and(|n|n.path=="system.console.screen"){
        return Some(ConsoleWatchTarget{vt_key:path.item_key.clone()})
    }
    if path.item_key.is_none() && path.canonical == "system.console" {
        return Some(ConsoleWatchTarget { vt_key: None });
    }
    if path.collection.as_deref() == Some("system.console")
        && path.member.is_none()
        && let Some(ref key) = path.item_key
    {
        return Some(ConsoleWatchTarget {
            vt_key: Some(key.clone()),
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
        domain: CanonicalDomain::Capabilities,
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
        pipeline: None,
        output_format,
    })
}

/// Parses a watch query string for an OS-pushed Tier-0 capability namespace target
/// (`events`/`system.events`, `audio.devices`, `display.monitors`, `appearance`, `clipboard`, and aliases),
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
            hint: "Watchable namespaces: `capability.transitions`, `events` (`system.events`), `audio.devices` (`audio`, `audio.devices.playback`, `audio.devices.recording`), `display.monitors` (`displays`), `appearance`, `clipboard` (`clipboard.mime`).".into(),
        });
    };
    let tokens = tokenize_command_str(query_str)?;
    parse_namespace_watch_clauses(ns_target, &tokens)
}

pub(super) fn resolve_namespace_watch_target(path: &NamespacePath) -> Option<NamespaceWatchTarget> {
    if path.item_key.is_some() {
        return None;
    }
    let target=s2_spec::manifest::lookup(&path.canonical)
        .filter(|n|matches!(n.path,"system.audio.inventory"|"system.audio.playback.inventory"|"system.audio.recording.inventory"|"system.display.inventory"|"system.console.inventory"|"system.clipboard.content"|"system.clipboard.formats"|"system.condition.inventory"
            |"system.package.inventory"|"system.package.updates"|"system.package.suggestion.inventory"
            |"system.power.battery.inventory"|"system.thermal.readings"))
        .map_or(path.canonical.as_str(),|n|n.provider);
    let canonical = match target {
        "system.capability.transitions" => "system.capability.transitions",
        "system.conditions" => "system.conditions",
        "system.events" => "system.events",
        "system.audio" | "system.audio.devices" => "system.audio.devices",
        "system.audio.devices.playback" => "system.audio.devices.playback",
        "system.audio.devices.recording" => "system.audio.devices.recording",
        "system.display" | "system.display.monitor" | "system.display.monitors" => {
            "system.display.monitors"
        }
        "system.console.vts" => "system.console.vts",
        "system.appearance" => "system.appearance",
        "system.clipboard" => "system.clipboard",
        "system.clipboard.mime" => "system.clipboard.mime",
        "system.update" => "system.update",
        "system.packages" | "system.packages.updates" | "system.packages.suggestions"
        | "system.power.telemetry" | "system.power.thermal" | "system.power.batteries"
        | "system.power.coverage" | "system.power.inhibitors" | "system.power.readiness"
        | "system.power.history" | "system.diagnostics" | "system.session.inventory"
        | "system.package.manager.inventory" | "system.power.wake_on_lan.inventory"
        | "system.power.wake_on_lan.cache" => target,
        _ => return None,
    };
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
        hint: "Use window 10m at_least 3 or watch metrics where <condition> for 30s.".into(),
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
        target.codec_entity().and_then(|name|crate::codec::s2_codec().codec().schema(name))
    };
    if let (Some(codec_entity), Some(schema)) = (target.codec_entity(), watch_schema) {
        let (rest,temporal)=if matches!(target.canonical.as_str(),"system.events" | crate::transitions::DOMAIN){
            temporal_clauses(tokens,false)?
        }else{(tokens.to_vec(),None)};
        let decoded = decode_with_s2_codec(codec_entity, schema, &rest)?;
        reject_disallowed_clauses(&decoded, &["every", "within", "changes_only", "as"])?;

        let interval = match decoded.clauses.value("every") {
            Some(raw) => parse_duration(raw)?,
            None if target.canonical == "system.capability.transitions" => crate::transitions::DEFAULT_INTERVAL,
            None if target.canonical == "system.conditions" => std::time::Duration::from_secs(5),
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
            domain: CanonicalDomain::Capabilities,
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
        domain: CanonicalDomain::Capabilities,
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
        pipeline: None,
        output_format,
    })
}

fn ensure_watchable_domain(domain: CanonicalDomain) -> Result<&'static Schema, S2Error> {
    schema_for_domain(domain).ok_or_else(|| S2Error::Query {
        domain: domain.name().to_owned(),
        message: format!("domain `{}` does not support `watch` streams", domain.name()),
        hint: "Watchable domains: lan, services, processes, sockets, memory, storage, devices, metrics."
            .into(),
    })
}

pub(super) fn parse_watch_clauses(domain: CanonicalDomain, tokens: &[String]) -> Result<WatchSpec, S2Error> {
    let schema = ensure_watchable_domain(domain)?;
    let (tokens,temporal)=temporal_clauses(tokens,domain==CanonicalDomain::Metrics)?;
    let domain_name = domain.name();

    let mut point_key: Option<String> = None;
    let mut start = 0usize;
    if let Some(first) = tokens.first()
        && !is_watch_clause_keyword(first)
    {
        point_key = Some(first.clone());
        start = 1;
    }

    let decoded = decode_with_s2_codec(domain_name, schema, &tokens[start..])?;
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
        pipeline: None,
        output_format,
    })
}

// ============================================================================
// Hot `s2_codec()` Bridge & Lightweight S² Shell-Sugar Normalizer
// ============================================================================

/// Extra non-scalar fields allowed in `select` (e.g. `bands`/`channels` on `audio.spectrum`,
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

fn parse_audio_pipeline_source_token(tok: &str) -> Option<(Option<String>, AudioDirection)> {
    if let Ok(path)=NamespacePath::parse(tok) && let Some(n)=s2_spec::manifest::resolve(&path) {
        match n.path{
            "system.audio.playback.samples"=>return Some((path.item_key,AudioDirection::Playback)),
            "system.audio.recording.samples"=>return Some((path.item_key,AudioDirection::Recording)),
            _=>{}
        }
    }
    let trimmed = tok.trim();
    if trimmed.is_empty() || is_file_image_token(trimmed) {
        return None;
    }
    let stripped = trimmed
        .strip_suffix(".spectrum")
        .or_else(|| trimmed.strip_suffix(".SPECTRUM"))
        .unwrap_or(trimmed);
    let low = stripped.to_ascii_lowercase();

    match low.as_str() {
        "audio"
        | "system.audio"
        | "audio/playback"
        | "audio.playback"
        | "system.audio/playback"
        | "audio.devices.playback"
        | "system.audio.devices.playback" => return Some((None, AudioDirection::Playback)),
        "audio/mic"
        | "audio/recording"
        | "audio.mic"
        | "audio.recording"
        | "system.audio/mic"
        | "system.audio/recording"
        | "audio.devices.recording"
        | "system.audio.devices.recording" => return Some((None, AudioDirection::Recording)),
        _ => {}
    }

    for prefix in [
        "audio/playback/",
        "system.audio/playback/",
        "audio.devices.playback/",
        "system.audio.devices.playback/",
    ] {
        if low.starts_with(prefix) {
            let id = stripped[prefix.len()..].trim();
            if !id.is_empty() {
                return Some((Some(id.to_owned()), AudioDirection::Playback));
            }
        }
    }
    for prefix in [
        "audio/mic/",
        "audio/recording/",
        "system.audio/mic/",
        "system.audio/recording/",
        "audio.devices.recording/",
        "system.audio.devices.recording/",
    ] {
        if low.starts_with(prefix) {
            let id = stripped[prefix.len()..].trim();
            if !id.is_empty() {
                return Some((Some(id.to_owned()), AudioDirection::Recording));
            }
        }
    }
    for prefix in ["audio/", "system.audio/"] {
        if low.starts_with(prefix) {
            let id = stripped[prefix.len()..].trim();
            if !id.is_empty() && !id.contains('/') {
                return Some((Some(id.to_owned()), AudioDirection::Playback));
            }
        }
    }
    None
}

fn parse_screen_pipeline_source_token(tok: &str) -> Option<Option<String>> {
    if is_file_image_token(tok) {
        return None;
    }
    let ns = NamespacePath::parse(tok).ok()?;
    let (mon, _) = ns.display_capture_target()?;
    Some(mon.map(str::to_owned))
}

fn is_media_source_token(tok: &str) -> bool {
    is_file_image_token(tok)
        || parse_audio_pipeline_source_token(tok).is_some()
        || parse_screen_pipeline_source_token(tok).is_some()
}

fn scan_explicit_as_format(tokens: &[String]) -> Option<S2OutputFormat> {
    let mut i = 0usize;
    while i < tokens.len() {
        let low = tokens[i].to_ascii_lowercase();
        if matches!(low.as_str(), "as" | "--as" | "format") {
            if let Some(val) = tokens.get(i + 1) {
                return S2OutputFormat::parse(val).ok();
            }
            return None;
        }
        if let Some(val) = tokens[i]
            .strip_prefix("as=")
            .or_else(|| tokens[i].strip_prefix("--as="))
            .or_else(|| tokens[i].strip_prefix("format="))
        {
            return S2OutputFormat::parse(val).ok();
        }
        i += 1;
    }
    None
}

fn has_pipeline_combinator(tokens: &[String]) -> bool {
    let mut depth = 0usize;
    let mut in_where = false;
    for (i, tok) in tokens.iter().enumerate() {
        if tok == "(" {
            depth += 1;
            continue;
        }
        if tok == ")" {
            depth = depth.saturating_sub(1);
            continue;
        }
        if depth > 0 {
            continue;
        }
        let low = tok.to_ascii_lowercase();
        if low == "where" {
            in_where = true;
            continue;
        }
        if tok == "+" {
            return true;
        }
        if low == "and"
            && !in_where
            && tokens.get(i + 1).is_some_and(|n| is_media_source_token(n))
        {
            return true;
        }
        if is_query_clause_keyword(tok) {
            in_where = false;
        }
    }
    false
}

fn has_gain_clause(tokens: &[String]) -> bool {
    tokens.iter().any(|t| {
        let low = t.to_ascii_lowercase();
        low == "gain"
            || low == "--gain"
            || low.starts_with("gain=")
            || low.starts_with("--gain=")
    })
}

fn has_pipeline_encode_clause(tokens: &[String]) -> bool {
    tokens.iter().any(|t| {
        let low = t.to_ascii_lowercase();
        matches!(low.as_str(), "hw" | "--hw" | "bitrate" | "--bitrate")
            || low.starts_with("hw=")
            || low.starts_with("--hw=")
            || low.starts_with("bitrate=")
            || low.starts_with("--bitrate=")
    })
}

fn should_parse_as_media_pipeline(tail: &[String]) -> bool {
    let Some(first) = tail.first() else {
        return false;
    };
    if is_file_image_token(first) || has_pipeline_combinator(tail) {
        return true;
    }
    let explicit_fmt = scan_explicit_as_format(tail);
    if explicit_fmt.is_some_and(S2OutputFormat::is_media_stream) {
        return true;
    }
    if parse_screen_pipeline_source_token(first).is_some() && has_pipeline_encode_clause(tail) {
        return true;
    }
    if parse_audio_pipeline_source_token(first).is_some() {
        let first_low = first.to_ascii_lowercase();
        let is_shorthand_audio_track = first_low.starts_with("audio/")
            || first_low.starts_with("system.audio/")
            || matches!(
                first_low.as_str(),
                "audio.mic" | "audio.recording" | "audio.playback"
            );
        if first_low.ends_with(".samples") || is_shorthand_audio_track
            || has_gain_clause(tail)
            || matches!(
                explicit_fmt,
                Some(
                    S2OutputFormat::ImagePng
                        | S2OutputFormat::ImageJpeg
                        | S2OutputFormat::Wire(WireFormat::MultipartMixedReplace)
                )
            )
        {
            return true;
        }
    }
    false
}

fn parse_gain_value(raw: &str) -> Result<f32, S2Error> {
    let v: f32 = raw.trim().parse().map_err(|_| S2Error::Parse {
        message: format!("invalid audio `gain` value `{raw}`"),
        hint: "Specify a non-negative linear gain multiplier between 0.0 and 4.0 (e.g. `gain=0.7`)."
            .into(),
    })?;
    if !v.is_finite() || !(0.0..=4.0).contains(&v) {
        return Err(S2Error::Parse {
            message: format!("audio `gain` value `{raw}` out of range"),
            hint: "Specify a gain multiplier between 0.0 and 4.0 (e.g. `gain=0.7`, `gain=1.0`)."
                .into(),
        });
    }
    Ok(v)
}

fn parse_hw_accel_value(raw: &str) -> Result<HardwareAccel, S2Error> {
    HardwareAccel::parse_str(raw).map_err(|message| S2Error::Parse {
        message,
        hint: "Supported `hw` values: auto | on | off (e.g. `hw=auto`, `hw=on`, `hw=off`).".into(),
    })
}

fn parse_bitrate_kbps_value(raw: &str) -> Result<u32, S2Error> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err(S2Error::Parse {
            message: "empty `bitrate` value".into(),
            hint: "Specify kbps or Mbps (e.g. `bitrate=4000`, `bitrate=2500k`, `bitrate=2.5M`)."
                .into(),
        });
    }
    let (num_str, mult): (&str, f64) = if let Some(v) = s.strip_suffix("mbps") {
        (v, 1000.0)
    } else if let Some(v) = s.strip_suffix('m') {
        (v, 1000.0)
    } else if let Some(v) = s.strip_suffix("kbps") {
        (v, 1.0)
    } else if let Some(v) = s.strip_suffix('k') {
        (v, 1.0)
    } else {
        (s.as_str(), 1.0)
    };
    let amount: f64 = num_str.trim().parse().map_err(|_| S2Error::Parse {
        message: format!("invalid `bitrate` value `{raw}`"),
        hint: "Specify kbps or Mbps (e.g. `bitrate=4000`, `bitrate=1500k`, `bitrate=2.5M`).".into(),
    })?;
    if !amount.is_finite() || amount <= 0.0 {
        return Err(S2Error::Parse {
            message: format!("`bitrate` value `{raw}` must be strictly positive"),
            hint: "Specify a positive bitrate between 64k and 100M (e.g. `bitrate=4M`).".into(),
        });
    }
    let kbps = (amount * mult).round();
    if !kbps.is_finite() {
        return Err(S2Error::Parse {
            message: format!("`bitrate` value `{raw}` is out of range"),
            hint: "Specify a positive bitrate between 64k and 100M (e.g. `bitrate=4M`).".into(),
        });
    }
    Ok((kbps.clamp(64.0, 100_000.0)) as u32)
}

fn parse_on_off_value(clause: &str, raw: &str) -> Result<bool, S2Error> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" => Ok(true),
        "off" | "false" | "0" | "no" => Ok(false),
        _ => Err(S2Error::Parse {
            message: format!("invalid `{clause}` value `{raw}`"),
            hint: format!("Supported values for `{clause}`: on | off (e.g. `{clause}=off`)."),
        }),
    }
}

fn parse_bool_value(clause: &str, raw: &str) -> Result<bool, S2Error> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(S2Error::Parse {
            message: format!("invalid `{clause}` value `{raw}`"),
            hint: format!("Supported values for `{clause}`: true | false (e.g. `{clause}=true`)."),
        }),
    }
}

fn parse_take_value(raw: &str) -> Result<usize, S2Error> {
    raw.trim().parse::<usize>().map_err(|_| S2Error::Parse {
        message: format!("invalid `take` value `{raw}`"),
        hint: "Specify a non-negative integer limit (e.g. `take 10`).".into(),
    })
}

fn parse_single_pipeline_track(tokens: &[String]) -> Result<PipelineSource, S2Error> {
    let Some(head) = tokens.first() else {
        return Err(S2Error::Parse {
            message: "empty track in media pipeline".into(),
            hint: "Provide a source before and after `+` / `and` (e.g. `screen.capture + audio as mp4`).".into(),
        });
    };
    let rest = &tokens[1..];

    if let Some(file_kind) = classify_file_source(head) {
        match file_kind {
            FileSourceKind::Image => {
                let mut width: Option<u32> = None;
                let mut mode = DisplayColorMode::Rgb;
                let mut idx = 0usize;
                while idx < rest.len() {
                    let tok = &rest[idx];
                    let low = tok.to_ascii_lowercase();
                    if matches!(low.as_str(), "width" | "--width") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires a pixel width value"),
                            hint: "Example: `width=1280`.".into(),
                        })?;
                        width = Some(parse_display_width_value(val)?);
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("width=")
                        .or_else(|| tok.strip_prefix("--width="))
                    {
                        width = Some(parse_display_width_value(val)?);
                        idx += 1;
                    } else if matches!(low.as_str(), "mode" | "--mode") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires a color mode (`rgb` or `gray`)"),
                            hint: "Example: `mode=gray`.".into(),
                        })?;
                        mode = parse_display_mode_value(val)?;
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("mode=")
                        .or_else(|| tok.strip_prefix("--mode="))
                    {
                        mode = parse_display_mode_value(val)?;
                        idx += 1;
                    } else {
                        return Err(S2Error::Parse {
                            message: format!("unexpected token `{tok}` on image file track `{head}`"),
                            hint: "Supported image file track options: `width=<32..=3840>`, `mode=rgb|gray`."
                                .into(),
                        });
                    }
                }
                return Ok(PipelineSource::FileImage {
                    path: head.clone(),
                    width,
                    mode,
                });
            }
            FileSourceKind::VideoMedia | FileSourceKind::AudioMedia => {
                let signals = match file_kind {
                    FileSourceKind::VideoMedia => SignalSet::AV,
                    FileSourceKind::AudioMedia => SignalSet::AUDIO,
                    FileSourceKind::Image => unreachable!(),
                };
                let mut width: Option<u32> = None;
                let mut mode = DisplayColorMode::Rgb;
                let mut video_enabled = signals.has_visual();
                let mut audio_enabled = signals.has_audio();
                let mut gain = default_pipeline_audio_gain();
                let mut channels: Option<AudioChannelLayout> = None;
                let mut loop_media = false;
                let mut idx = 0usize;

                while idx < rest.len() {
                    let tok = &rest[idx];
                    let low = tok.to_ascii_lowercase();
                    if matches!(low.as_str(), "width" | "--width") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires a pixel width value"),
                            hint: "Example: `width=1280`.".into(),
                        })?;
                        width = Some(parse_display_width_value(val)?);
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("width=")
                        .or_else(|| tok.strip_prefix("--width="))
                    {
                        width = Some(parse_display_width_value(val)?);
                        idx += 1;
                    } else if matches!(low.as_str(), "mode" | "--mode") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires a color mode (`rgb` or `gray`)"),
                            hint: "Example: `mode=gray`.".into(),
                        })?;
                        mode = parse_display_mode_value(val)?;
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("mode=")
                        .or_else(|| tok.strip_prefix("--mode="))
                    {
                        mode = parse_display_mode_value(val)?;
                        idx += 1;
                    } else if matches!(low.as_str(), "audio" | "--audio") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires `on` or `off`"),
                            hint: "Example: `audio=off`.".into(),
                        })?;
                        audio_enabled = parse_on_off_value("audio", val)?;
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("audio=")
                        .or_else(|| tok.strip_prefix("--audio="))
                    {
                        audio_enabled = parse_on_off_value("audio", val)?;
                        idx += 1;
                    } else if matches!(low.as_str(), "video" | "--video") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires `on` or `off`"),
                            hint: "Example: `video=off`.".into(),
                        })?;
                        video_enabled = parse_on_off_value("video", val)?;
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("video=")
                        .or_else(|| tok.strip_prefix("--video="))
                    {
                        video_enabled = parse_on_off_value("video", val)?;
                        idx += 1;
                    } else if matches!(low.as_str(), "gain" | "--gain") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires a numeric gain value"),
                            hint: "Example: `gain=0.8`.".into(),
                        })?;
                        gain = parse_gain_value(val)?;
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("gain=")
                        .or_else(|| tok.strip_prefix("--gain="))
                    {
                        gain = parse_gain_value(val)?;
                        idx += 1;
                    } else if matches!(
                        low.as_str(),
                        "channels" | "--channels" | "layout" | "--layout"
                    ) {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires an audio channel layout"),
                            hint: "Example: `channels=stereo` or `channels=mono`.".into(),
                        })?;
                        channels = Some(parse_spectrum_layout_value(val)?);
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("channels=")
                        .or_else(|| tok.strip_prefix("--channels="))
                        .or_else(|| tok.strip_prefix("layout="))
                        .or_else(|| tok.strip_prefix("--layout="))
                    {
                        channels = Some(parse_spectrum_layout_value(val)?);
                        idx += 1;
                    } else if matches!(low.as_str(), "loop" | "--loop") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires `true` or `false`"),
                            hint: "Example: `loop=true`.".into(),
                        })?;
                        loop_media = parse_bool_value("loop", val)?;
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("loop=")
                        .or_else(|| tok.strip_prefix("--loop="))
                    {
                        loop_media = parse_bool_value("loop", val)?;
                        idx += 1;
                    } else {
                        return Err(S2Error::Parse {
                            message: format!("unexpected token `{tok}` on media file track `{head}`"),
                            hint: "Supported media file track options: `width=`, `mode=rgb|gray`, `audio=on|off`, `video=on|off`, `gain=`, `channels=`, `loop=true|false`."
                                .into(),
                        });
                    }
                }

                return Ok(PipelineSource::FileMedia {
                    path: head.clone(),
                    width,
                    mode,
                    video_enabled,
                    audio_enabled,
                    gain,
                    channels,
                    loop_media,
                    signals,
                });
            }
        }
    }

    if let Some((device_key, direction)) = parse_audio_pipeline_source_token(head) {
        let mut gain = default_pipeline_audio_gain();
        let mut channels: Option<AudioChannelLayout> = None;
        let mut idx = 0usize;
        while idx < rest.len() {
            let tok = &rest[idx];
            let low = tok.to_ascii_lowercase();
            if matches!(low.as_str(), "gain" | "--gain") {
                idx += 1;
                let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires a numeric gain value"),
                    hint: "Example: `gain=0.7`.".into(),
                })?;
                gain = parse_gain_value(val)?;
                idx += 1;
            } else if let Some(val) = tok
                .strip_prefix("gain=")
                .or_else(|| tok.strip_prefix("--gain="))
            {
                gain = parse_gain_value(val)?;
                idx += 1;
            } else if matches!(low.as_str(), "channels" | "--channels" | "layout" | "--layout") {
                idx += 1;
                let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires an audio channel layout"),
                    hint: "Example: `channels=stereo` or `channels=mono`.".into(),
                })?;
                channels = Some(parse_spectrum_layout_value(val)?);
                idx += 1;
            } else if let Some(val) = tok
                .strip_prefix("channels=")
                .or_else(|| tok.strip_prefix("--channels="))
                .or_else(|| tok.strip_prefix("layout="))
                .or_else(|| tok.strip_prefix("--layout="))
            {
                channels = Some(parse_spectrum_layout_value(val)?);
                idx += 1;
            } else {
                return Err(S2Error::Parse {
                    message: format!("unexpected token `{tok}` on audio track `{head}`"),
                    hint: "Supported audio track options: `gain=<0.0..=4.0>`, `channels=mono|stereo|quad|5.1|7.1|native`."
                        .into(),
                });
            }
        }
        return Ok(PipelineSource::Audio {
            device_key,
            direction,
            gain,
            channels,
        });
    }

    if let Some(monitor_key) = parse_screen_pipeline_source_token(head) {
        let mut width: Option<u32> = None;
        let mut mode = DisplayColorMode::Rgb;
        let mut interval = default_pipeline_video_interval();
        let mut motion_filter: Option<WireQuery> = None;

        if !rest.is_empty() {
            let decoded =
                decode_with_s2_codec("display.capture", DisplayPreviewFrame::schema(), rest)?;
            reject_disallowed_clauses(&decoded, &["width", "mode", "compression", "every"])?;
            if let Some(raw_w) = decoded.clauses.value("width") {
                width = Some(parse_display_width_value(raw_w)?);
            }
            if let Some(raw_m) = decoded.clauses.value("mode") {
                mode = parse_display_mode_value(raw_m)?;
            }
            if let Some(raw_e) = decoded.clauses.value("every") {
                interval = parse_duration(raw_e)?;
            }
            if decoded.query.filter.is_some() {
                motion_filter = Some(decoded.query.clone());
            }
        }

        return Ok(PipelineSource::ScreenCapture {
            monitor_key,
            width,
            mode,
            interval,
            motion_filter,
        });
    }

    Err(S2Error::Parse {
        message: format!("unknown media pipeline source `{head}`"),
        hint: "Valid pipeline sources: `screen.capture[/<id>]`, `audio[/playback|mic|recording][/<id>]`, or a local image/media file path (`'.\\pic.jpg'`, `'.\\clip.mkv'`, `'.\\song.wav'`).".into(),
    })
}

fn parse_media_pipeline_tokens(tokens: &[String]) -> Result<WatchSpec, S2Error> {
    let mut track_groups: Vec<Vec<String>> = Vec::new();
    let mut current_track: Vec<String> = Vec::new();
    let mut output: Option<S2OutputFormat> = None;
    let mut take: Option<usize> = None;
    let mut within: Option<Duration> = None;
    let mut hw = HardwareAccel::Auto;
    let mut bitrate_kbps: Option<u32> = None;
    let mut pipeline_every: Option<Duration> = None;

    let mut depth = 0usize;
    let mut in_where = false;
    let mut seen_as = false;
    let mut i = 0usize;

    while i < tokens.len() {
        let tok = &tokens[i];
        if tok == "(" {
            depth += 1;
            current_track.push(tok.clone());
            i += 1;
            continue;
        }
        if tok == ")" {
            depth = depth.saturating_sub(1);
            current_track.push(tok.clone());
            i += 1;
            continue;
        }

        if depth == 0 {
            let low = tok.to_ascii_lowercase();
            if tok == "+" {
                if current_track.is_empty() {
                    return Err(S2Error::Parse {
                        message: "empty track before `+` in media pipeline".into(),
                        hint: "Example: `watch screen.capture + audio as mp4`.".into(),
                    });
                }
                track_groups.push(std::mem::take(&mut current_track));
                in_where = false;
                i += 1;
                continue;
            }
            if low == "and"
                && !in_where
                && tokens.get(i + 1).is_some_and(|n| is_media_source_token(n))
            {
                if current_track.is_empty() {
                    return Err(S2Error::Parse {
                        message: "empty track before `and` in media pipeline".into(),
                        hint: "Example: `watch screen.capture and audio as mp4`.".into(),
                    });
                }
                track_groups.push(std::mem::take(&mut current_track));
                i += 1;
                continue;
            }

            if matches!(low.as_str(), "as" | "--as" | "format") {
                i += 1;
                let val = tokens.get(i).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires an output format"),
                    hint: "Example: `as wav`, `as aac`, `as mp3`, `as mp4`, `as mjpeg`.".into(),
                })?;
                output = Some(S2OutputFormat::parse(val)?);
                seen_as = true;
                in_where = false;
                i += 1;
                continue;
            }
            if let Some(val) = tok
                .strip_prefix("as=")
                .or_else(|| tok.strip_prefix("--as="))
                .or_else(|| tok.strip_prefix("format="))
            {
                output = Some(S2OutputFormat::parse(val)?);
                seen_as = true;
                in_where = false;
                i += 1;
                continue;
            }

            if matches!(low.as_str(), "hw" | "--hw") {
                i += 1;
                let val = tokens.get(i).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires `auto`, `on`, or `off`"),
                    hint: "Example: `hw=on` or `hw=off`.".into(),
                })?;
                hw = parse_hw_accel_value(val)?;
                in_where = false;
                i += 1;
                continue;
            }
            if let Some(val) = tok
                .strip_prefix("hw=")
                .or_else(|| tok.strip_prefix("--hw="))
            {
                hw = parse_hw_accel_value(val)?;
                in_where = false;
                i += 1;
                continue;
            }

            if matches!(low.as_str(), "bitrate" | "--bitrate") {
                i += 1;
                let val = tokens.get(i).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires a bitrate value"),
                    hint: "Example: `bitrate=4M` or `bitrate=2500k`.".into(),
                })?;
                bitrate_kbps = Some(parse_bitrate_kbps_value(val)?);
                in_where = false;
                i += 1;
                continue;
            }
            if let Some(val) = tok
                .strip_prefix("bitrate=")
                .or_else(|| tok.strip_prefix("--bitrate="))
            {
                bitrate_kbps = Some(parse_bitrate_kbps_value(val)?);
                in_where = false;
                i += 1;
                continue;
            }

            if matches!(low.as_str(), "take" | "limit" | "top") {
                i += 1;
                let val = tokens.get(i).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires an integer limit"),
                    hint: "Example: `take 10`.".into(),
                })?;
                take = Some(parse_take_value(val)?);
                in_where = false;
                i += 1;
                continue;
            }
            if let Some(val) = tok
                .strip_prefix("take=")
                .or_else(|| tok.strip_prefix("limit="))
            {
                take = Some(parse_take_value(val)?);
                in_where = false;
                i += 1;
                continue;
            }

            if matches!(low.as_str(), "within" | "--within" | "timeout" | "for") {
                i += 1;
                let val = tokens.get(i).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires a duration value"),
                    hint: "Example: `within 10s`.".into(),
                })?;
                within = Some(parse_duration(val)?);
                in_where = false;
                i += 1;
                continue;
            }
            if let Some(val) = tok
                .strip_prefix("within=")
                .or_else(|| tok.strip_prefix("--within="))
                .or_else(|| tok.strip_prefix("timeout="))
            {
                within = Some(parse_duration(val)?);
                in_where = false;
                i += 1;
                continue;
            }

            // Allow `every <dur>` anywhere (on screen track, after `+ audio/playback`, or after `as <format>`).
            let current_is_screen = current_track
                .first()
                .is_some_and(|h| parse_screen_pipeline_source_token(h).is_some());
            if (seen_as || !current_is_screen)
                && matches!(low.as_str(), "every" | "--every" | "interval")
            {
                i += 1;
                let val = tokens.get(i).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires a duration or frequency value"),
                    hint: "Example: `every 30hz` or `every 500ms`.".into(),
                })?;
                pipeline_every = Some(parse_duration(val)?);
                in_where = false;
                i += 1;
                continue;
            }
            if (seen_as || !current_is_screen)
                && let Some(val) = tok
                    .strip_prefix("every=")
                    .or_else(|| tok.strip_prefix("--every="))
                    .or_else(|| tok.strip_prefix("interval="))
            {
                pipeline_every = Some(parse_duration(val)?);
                in_where = false;
                i += 1;
                continue;
            }

            if low == "where" {
                in_where = true;
            } else if is_query_clause_keyword(tok) {
                in_where = false;
            }
        }

        current_track.push(tok.clone());
        i += 1;
    }

    if current_track.is_empty() {
        return Err(S2Error::Parse {
            message: "empty track after `+` / `and` in media pipeline".into(),
            hint: "Provide a source after `+` or `and` (e.g. `watch screen.capture + audio as mp4`)."
                .into(),
        });
    }
    track_groups.push(current_track);

    let mut sources = Vec::with_capacity(track_groups.len());
    for group in &track_groups {
        sources.push(parse_single_pipeline_track(group)?);
    }

    if let Some(every_dur) = pipeline_every {
        for src in &mut sources {
            if let PipelineSource::ScreenCapture { interval, .. } = src {
                *interval = every_dur;
            }
        }
    }

    let resolved_output = output.unwrap_or_else(|| {
        if sources.len() == 1 && matches!(sources[0], PipelineSource::FileImage { .. }) {
            S2OutputFormat::Wire(WireFormat::MultipartMixedReplace)
        } else if sources.iter().all(|s| !s.signal_set().has_visual()) {
            S2OutputFormat::AudioWav
        } else {
            S2OutputFormat::VideoMp4
        }
    });

    let pipeline = PipelineSpec {
        sources,
        output: resolved_output,
        take,
        within,
        hw,
        bitrate_kbps,
    };
    validate_pipeline_slots(&pipeline)?;
    Ok(WatchSpec::for_pipeline(pipeline))
}

/// Parses a Web/HTTP media pipeline expression consisting of a source expression
/// (e.g. `"screen.capture + audio/playback"`, `"audio/mic"`, `".\\cover.jpg + audio"`)
/// and optional query/format tail (e.g. `"width=1280 every 30hz gain=0.7 as mp4"`).
pub fn parse_pipeline_query_str(src_expr: &str, query_str: &str) -> Result<WatchSpec, S2Error> {
    let src_tokens = tokenize_command_str(src_expr)?;
    let query_tokens = tokenize_command_str(query_str)?;
    if src_tokens.is_empty() {
        return Err(S2Error::Parse {
            message: "empty media pipeline source expression".into(),
            hint: "Provide a media source such as `audio`, `screen.capture + audio`, or `file://./pic.jpg`."
                .into(),
        });
    }

    // First try direct concatenation (works when options belong to the last track or single track).
    let mut combined = src_tokens.clone();
    combined.extend(query_tokens.iter().cloned());
    if let Ok(spec) = parse_media_pipeline_tokens(&combined) {
        return Ok(spec);
    }

    // Fallback for multi-track Web query params where image/audio options are passed flat in `query_str`
    // (e.g. `src_expr = "screen.capture + audio"`, `query_str = "width=1280 every 30hz gain=0.7 as mp4"`).
    let mut base_spec = parse_media_pipeline_tokens(&src_tokens)?;
    let Some(ref mut pipeline) = base_spec.pipeline else {
        return Ok(base_spec);
    };

    let mut idx = 0usize;
    while idx < query_tokens.len() {
        let tok = &query_tokens[idx];
        let low = tok.to_ascii_lowercase();
        if matches!(low.as_str(), "as" | "--as" | "format") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires an output format"),
                hint: "Example: `as wav`, `as aac`, `as mp3`, `as mp4`, `as mjpeg`.".into(),
            })?;
            pipeline.output = S2OutputFormat::parse(val)?;
            base_spec.output_format = Some(pipeline.output);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("as=")
            .or_else(|| tok.strip_prefix("--as="))
            .or_else(|| tok.strip_prefix("format="))
        {
            pipeline.output = S2OutputFormat::parse(val)?;
            base_spec.output_format = Some(pipeline.output);
            idx += 1;
        } else if matches!(low.as_str(), "hw" | "--hw") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires `auto`, `on`, or `off`"),
                hint: "Example: `hw=on`.".into(),
            })?;
            pipeline.hw = parse_hw_accel_value(val)?;
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("hw=")
            .or_else(|| tok.strip_prefix("--hw="))
        {
            pipeline.hw = parse_hw_accel_value(val)?;
            idx += 1;
        } else if matches!(low.as_str(), "bitrate" | "--bitrate") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a bitrate value"),
                hint: "Example: `bitrate=4M`.".into(),
            })?;
            pipeline.bitrate_kbps = Some(parse_bitrate_kbps_value(val)?);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("bitrate=")
            .or_else(|| tok.strip_prefix("--bitrate="))
        {
            pipeline.bitrate_kbps = Some(parse_bitrate_kbps_value(val)?);
            idx += 1;
        } else if matches!(low.as_str(), "width" | "--width") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a pixel width value"),
                hint: "Example: `width=1280`.".into(),
            })?;
            let w = parse_display_width_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::ScreenCapture { width, .. }
                    | PipelineSource::FileImage { width, .. }
                    | PipelineSource::FileMedia { width, .. } => {
                        if width.is_none() {
                            *width = Some(w);
                        }
                    }
                    PipelineSource::Audio { .. } => {}
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("width=")
            .or_else(|| tok.strip_prefix("--width="))
        {
            let w = parse_display_width_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::ScreenCapture { width, .. }
                    | PipelineSource::FileImage { width, .. }
                    | PipelineSource::FileMedia { width, .. } => {
                        if width.is_none() {
                            *width = Some(w);
                        }
                    }
                    PipelineSource::Audio { .. } => {}
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "mode" | "--mode") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a color mode"),
                hint: "Example: `mode=gray`.".into(),
            })?;
            let m = parse_display_mode_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::ScreenCapture { mode, .. }
                    | PipelineSource::FileImage { mode, .. }
                    | PipelineSource::FileMedia { mode, .. } => *mode = m,
                    PipelineSource::Audio { .. } => {}
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("mode=")
            .or_else(|| tok.strip_prefix("--mode="))
        {
            let m = parse_display_mode_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::ScreenCapture { mode, .. }
                    | PipelineSource::FileImage { mode, .. }
                    | PipelineSource::FileMedia { mode, .. } => *mode = m,
                    PipelineSource::Audio { .. } => {}
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "every" | "--every" | "interval") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a duration or frequency"),
                hint: "Example: `every 30hz`.".into(),
            })?;
            let d = parse_duration(val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::ScreenCapture { interval, .. } = src {
                    *interval = d;
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("every=")
            .or_else(|| tok.strip_prefix("--every="))
            .or_else(|| tok.strip_prefix("interval="))
        {
            let d = parse_duration(val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::ScreenCapture { interval, .. } = src {
                    *interval = d;
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "gain" | "--gain") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a numeric gain"),
                hint: "Example: `gain=0.7`.".into(),
            })?;
            let g = parse_gain_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::Audio { gain, .. }
                    | PipelineSource::FileMedia { gain, .. } => *gain = g,
                    _ => {}
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("gain=")
            .or_else(|| tok.strip_prefix("--gain="))
        {
            let g = parse_gain_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::Audio { gain, .. }
                    | PipelineSource::FileMedia { gain, .. } => *gain = g,
                    _ => {}
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "channels" | "--channels" | "layout" | "--layout") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires an audio channel layout"),
                hint: "Example: `channels=stereo`.".into(),
            })?;
            let layout = parse_spectrum_layout_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::Audio { channels, .. }
                    | PipelineSource::FileMedia { channels, .. } => *channels = Some(layout),
                    _ => {}
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("channels=")
            .or_else(|| tok.strip_prefix("--channels="))
            .or_else(|| tok.strip_prefix("layout="))
            .or_else(|| tok.strip_prefix("--layout="))
        {
            let layout = parse_spectrum_layout_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::Audio { channels, .. }
                    | PipelineSource::FileMedia { channels, .. } => *channels = Some(layout),
                    _ => {}
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "audio" | "--audio") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires `on` or `off`"),
                hint: "Example: `audio=off`.".into(),
            })?;
            let enabled = parse_on_off_value("audio", val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { audio_enabled, .. } = src {
                    *audio_enabled = enabled;
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("audio=")
            .or_else(|| tok.strip_prefix("--audio="))
        {
            let enabled = parse_on_off_value("audio", val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { audio_enabled, .. } = src {
                    *audio_enabled = enabled;
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "video" | "--video") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires `on` or `off`"),
                hint: "Example: `video=off`.".into(),
            })?;
            let enabled = parse_on_off_value("video", val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { video_enabled, .. } = src {
                    *video_enabled = enabled;
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("video=")
            .or_else(|| tok.strip_prefix("--video="))
        {
            let enabled = parse_on_off_value("video", val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { video_enabled, .. } = src {
                    *video_enabled = enabled;
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "loop" | "--loop") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires `true` or `false`"),
                hint: "Example: `loop=true`.".into(),
            })?;
            let enabled = parse_bool_value("loop", val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { loop_media, .. } = src {
                    *loop_media = enabled;
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("loop=")
            .or_else(|| tok.strip_prefix("--loop="))
        {
            let enabled = parse_bool_value("loop", val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { loop_media, .. } = src {
                    *loop_media = enabled;
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "take" | "limit" | "top") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires an integer limit"),
                hint: "Example: `take 10`.".into(),
            })?;
            let t = parse_take_value(val)?;
            pipeline.take = Some(t);
            base_spec.take = Some(t);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("take=")
            .or_else(|| tok.strip_prefix("limit="))
        {
            let t = parse_take_value(val)?;
            pipeline.take = Some(t);
            base_spec.take = Some(t);
            idx += 1;
        } else if matches!(low.as_str(), "within" | "--within" | "timeout" | "for") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a duration"),
                hint: "Example: `within 10s`.".into(),
            })?;
            let w = parse_duration(val)?;
            pipeline.within = Some(w);
            base_spec.within = Some(w);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("within=")
            .or_else(|| tok.strip_prefix("--within="))
            .or_else(|| tok.strip_prefix("timeout="))
        {
            let w = parse_duration(val)?;
            pipeline.within = Some(w);
            base_spec.within = Some(w);
            idx += 1;
        } else {
            return Err(S2Error::Parse {
                message: format!("unexpected token `{tok}` in media pipeline query"),
                hint: "Supported pipeline options: `width`, `mode`, `every`, `gain`, `channels`, `audio`, `video`, `loop`, `hw`, `bitrate`, `take`, `within`, `as <format>`.".into(),
            });
        }
    }

    validate_pipeline_slots(pipeline)?;
    Ok(base_spec)
}
