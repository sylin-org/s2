use crate::adapter::{HardwareAccel, S2Error};
use crate::codec::{DecodedQuery, S2OutputFormat, WireFormat, codec_err_to_s2, s2_codec};
use crate::pipeline_model::{
    PipelineSource, PipelineSpec, SignalSet, default_pipeline_audio_gain,
    default_pipeline_video_interval, validate_pipeline_slots,
};
use crate::watch::{
    ConsoleWatchTarget, DisplayWatchTarget, NamespaceWatchTarget, SpectrumWatchTarget, WatchSpec,
    default_console_watch_interval, default_display_watch_interval, default_spectrum_interval,
    default_system_events_interval, default_watch_interval, serde_domain,
};
use linqr::entity::{ColType, ColumnDef, Queryable, Schema};
use linqr_wire::{WireFilter, WireQuery};
use s2_spec::{
    AudioChannelLayout, AudioDeviceRecord, AudioDirection, AudioSpectrumFrame, CanonicalDomain,
    ClipboardMimeEntry, ConsoleVtRecord, DeviceExport, DeviceRecord, DisplayCaptureOptions,
    DisplayColorMode, DisplayCompression, DisplayMonitorRecord, DisplayPreviewFrame, MachineCard,
    MemoryPool, MetricSample, NamespaceCapabilityRow, NamespacePath, ProcessRecord,
    ServiceDependency, ServiceRecord, ServiceVerb, SetupCategory, SocketBinding, SpectrumOptions,
    StorageVolume, SystemEventRecord, WorkloadProfile, WorkloadSpec, is_namespace_moniker,
    parse_capacity_mb,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchMode {
    Sequential,
    Concurrent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HavingClause {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub negated: bool,
    pub subcollection: String,
    pub wire_query: WireQuery,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DomainQuery {
    #[serde(with = "serde_domain")]
    pub domain: CanonicalDomain,
    pub details: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub point_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub having: Option<HavingClause>,
    pub wire_query: WireQuery,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub output_format: Option<S2OutputFormat>,
}

#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum S2Command {
    Help,
    DescribeOverview,
    DescribeDomain(#[serde(with = "serde_domain")] CanonicalDomain),
    DescribeNamespace(NamespacePath),
    Ask(String),
    Batch {
        mode: BatchMode,
        clauses: Vec<S2Command>,
    },
    HostRollup,
    Card,
    Doctor,
    Setup {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        category: Option<SetupCategory>,
    },
    Explain(String),
    Snapshot {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        path: Option<String>,
    },
    Diff {
        path: String,
    },
    FleetExec {
        target_host: String,
        inner_cmd: String,
    },
    WorkloadRecommend {
        target_host: String,
        spec: WorkloadSpec,
    },
    ServiceAction {
        id: String,
        verb: ServiceVerb,
        dry_run: bool,
    },
    NamespaceGet {
        path: NamespacePath,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        mime_hint: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        query: Option<WireQuery>,
        #[serde(default)]
        details: bool,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        capture_opts: Option<DisplayCaptureOptions>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        output_format: Option<S2OutputFormat>,
    },
    NamespaceSet {
        path: NamespacePath,
        args: Vec<String>,
        dry_run: bool,
    },
    NamespaceRun {
        path: NamespacePath,
        args: Vec<String>,
        dry_run: bool,
    },
    Watch(WatchSpec),
    Query(DomainQuery),
}

/// Returns the LinqR entity schema for queryable canonical domains.
pub fn schema_for_domain(domain: CanonicalDomain) -> Option<&'static Schema> {
    match domain {
        CanonicalDomain::Lan => Some(MachineCard::schema()),
        CanonicalDomain::Capabilities => Some(NamespaceCapabilityRow::schema()),
        CanonicalDomain::Memory => Some(MemoryPool::schema()),
        CanonicalDomain::Storage => Some(StorageVolume::schema()),
        CanonicalDomain::Devices => Some(DeviceRecord::schema()),
        CanonicalDomain::Services => Some(ServiceRecord::schema()),
        CanonicalDomain::Processes => Some(ProcessRecord::schema()),
        CanonicalDomain::Sockets => Some(SocketBinding::schema()),
        CanonicalDomain::Metrics => Some(MetricSample::schema()),
        CanonicalDomain::This | CanonicalDomain::Card | CanonicalDomain::Doctor => None,
    }
}

/// Returns the LinqR entity schema for queryable Tier-0 namespace collections.
pub fn namespace_collection_schema(canonical: &str) -> Option<&'static Schema> {
    match canonical {
        "system.audio.devices"
        | "system.audio.devices.playback"
        | "system.audio.devices.recording" => Some(AudioDeviceRecord::schema()),
        "system.clipboard.mime" => Some(ClipboardMimeEntry::schema()),
        "system.display.monitors" => Some(DisplayMonitorRecord::schema()),
        "system.console.vts" => Some(ConsoleVtRecord::schema()),
        "system.power.telemetry" => Some(s2_spec::PowerTelemetry::schema()),
        "system.power.thermal" => Some(s2_spec::ThermalReading::schema()),
        "system.power.batteries" => Some(s2_spec::BatteryReading::schema()),
        "system.power.coverage" => Some(s2_spec::PowerCoverage::schema()),
        "system.capability.transitions" => Some(s2_spec::CapabilityTransition::schema()),
        "system.conditions" => Some(s2_spec::Condition::schema()),
        "system.diagnostics" => Some(s2_spec::DiagnosticReading::schema()),
        "system.power.inhibitors" => Some(s2_spec::PowerInhibitor::schema()),
        "system.power.readiness" => Some(s2_spec::PowerReadiness::schema()),
        "system.power.history" => Some(s2_spec::PowerEvent::schema()),
        "system.packages.suggestions" => Some(s2_spec::PackageSuggestion::schema()),
        "system.packages" | "system.packages.updates" => Some(s2_spec::PackageRecord::schema()),
        _ => None,
    }
}

/// Returns `true` when `token` looks like a capability namespace path (contains `.`, `/`, `[`)
/// or is a registered Tier-0 moniker (`audio`, `appearance`, `clock`/`time`, `clipboard`/`clip`,
/// `power`, `display`/`displays`, `network`/`net`, `notify`).
pub fn looks_like_namespace_token(token: &str) -> bool {
    let trimmed = token.trim();
    !trimmed.is_empty()
        && (trimmed.contains('.')
            || trimmed.contains('/')
            || trimmed.contains('[')
            || is_namespace_moniker(trimmed))
}

/// Formats valid field names for a schema into a compact error hint.
pub fn valid_fields_hint(schema: &'static Schema) -> String {
    schema
        .columns
        .iter()
        .map(|c| c.path.join("."))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Parses a human-friendly duration or frequency cadence literal
/// (`500ms`, `.5s`, `2s`, `5s`, `1m`, `1h`, `15hz`, `30hz`, `60hz`, `30fps`).
pub fn parse_duration(raw: &str) -> Result<Duration, S2Error> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err(S2Error::Parse {
            message: "empty duration value".into(),
            hint: "Use durations or frequencies like `500ms`, `.5s`, `2s`, `15hz`, `30hz`, or `60hz`.".into(),
        });
    }

    if let Some(num_str) = s.strip_suffix("hz").or_else(|| s.strip_suffix("fps")) {
        let hz: f64 = num_str.trim().parse().map_err(|_| S2Error::Parse {
            message: format!("invalid numeric frequency `{raw}`"),
            hint: "Use positive durations or frequencies like `500ms`, `.5s`, `15hz`, `30hz`, `60hz`, or `30fps`.".into(),
        })?;
        if !hz.is_finite() || hz <= 0.0 {
            return Err(S2Error::Parse {
                message: format!("frequency `{raw}` must be strictly positive"),
                hint: "Use positive frequencies like `0.5hz`, `15hz`, `30hz`, `60hz`, or `30fps` (up to `240hz`).".into(),
            });
        }
        if hz > 240.0 {
            return Err(S2Error::Parse {
                message: format!("frequency `{raw}` exceeds maximum supported cadence of 240hz"),
                hint: "Use a frequency between `0.5hz` and `240hz` (e.g. `15hz`, `30hz`, `60hz`, `120hz`).".into(),
            });
        }
        let micros = (1_000_000.0 / hz).round();
        if !micros.is_finite() || micros > (u64::MAX as f64) {
            return Err(S2Error::Parse {
                message: format!("frequency `{raw}` is out of supported range"),
                hint: "Use durations or frequencies like `500ms`, `.5s`, `15hz`, `30hz`, or `60hz`.".into(),
            });
        }
        return Ok(Duration::from_micros((micros as u64).max(1_000)));
    }

    let (num_str, multiplier_ms): (&str, f64) = if let Some(v) = s.strip_suffix("ms") {
        (v, 1.0)
    } else if let Some(v) = s.strip_suffix('s') {
        (v, 1_000.0)
    } else if let Some(v) = s.strip_suffix('m') {
        (v, 60_000.0)
    } else if let Some(v) = s.strip_suffix('h') {
        (v, 3_600_000.0)
    } else {
        return Err(S2Error::Parse {
            message: format!("invalid duration `{raw}`"),
            hint: "Specify a unit suffix: `ms`, `s`, `m`, `h`, `hz`, or `fps` (e.g. `500ms`, `.5s`, `15hz`, `30hz`, `60hz`)."
                .into(),
        });
    };

    let amount: f64 = num_str.trim().parse().map_err(|_| S2Error::Parse {
        message: format!("invalid numeric duration `{raw}`"),
        hint: "Use positive durations or frequencies like `500ms`, `.5s`, `15hz`, `30hz`, or `60hz`.".into(),
    })?;
    if !amount.is_finite() || amount <= 0.0 {
        return Err(S2Error::Parse {
            message: format!("duration `{raw}` must be strictly positive"),
            hint: "Use positive durations or frequencies like `500ms`, `.5s`, `15hz`, `30hz`, or `60hz`.".into(),
        });
    }
    let ms = (amount * multiplier_ms).round();
    if !ms.is_finite() || ms < 1.0 || ms > (u64::MAX as f64) {
        return Err(S2Error::Parse {
            message: format!("duration `{raw}` is out of supported range"),
            hint: "Use positive durations or frequencies like `500ms`, `.5s`, `15hz`, `30hz`, or `60hz`.".into(),
        });
    }
    Ok(Duration::from_millis(ms as u64))
}

/// Shell-aware tokenizer supporting single quotes, double quotes, and unquoted grouping parens
/// while preserving Windows backslashes in unquoted paths.
pub fn tokenize_command_str(input: &str) -> Result<Vec<String>, S2Error> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if q == '"' && c == '\\' {
                    if let Some(&next) = chars.peek() {
                        if next == '"' || next == '\\' {
                            current.push(chars.next().unwrap());
                        } else {
                            current.push(c);
                        }
                    } else {
                        current.push(c);
                    }
                } else {
                    current.push(c);
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    in_token = true;
                }
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                '(' | ')' => {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                    tokens.push(c.to_string());
                }
                _ => {
                    current.push(c);
                    in_token = true;
                }
            },
        }
    }

    if let Some(q) = quote {
        return Err(S2Error::Parse {
            message: format!("unterminated `{q}` quote in command"),
            hint: "Close all matching single or double quotes.".into(),
        });
    }
    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}

/// Parses a full S² command string into a typed [`S2Command`].
pub fn parse_command_str(input: &str) -> Result<S2Command, S2Error> {
    let tokens = tokenize_command_str(input)?;
    parse_tokens(&tokens)
}

/// Parses a domain-relative Shell-Native LINQ query string (e.g. from Web `?q=...`).
pub fn parse_domain_query_str(
    domain: CanonicalDomain,
    query_str: &str,
) -> Result<DomainQuery, S2Error> {
    let mut tokens = vec![domain.name().to_owned()];
    tokens.extend(tokenize_command_str(query_str)?);
    match parse_single_clause(&tokens)? {
        S2Command::Query(q) => Ok(q),
        other => Err(S2Error::Parse {
            message: format!("expected query for `{}` but parsed `{other:?}`", domain.name()),
            hint: "Use `[having <subcol>] [where <expr>] [orderby <field> [asc|desc]] [take <n>] [select <f1,f2>] [as <format>]`."
                .into(),
        }),
    }
}

/// Parses a domain-relative watch query string (e.g. from Web `/api/watch/<domain>?q=...`).
pub fn parse_watch_query_str(
    domain: CanonicalDomain,
    query_str: &str,
) -> Result<WatchSpec, S2Error> {
    let rest = tokenize_command_str(query_str)?;
    let watch_tail = strip_lan_cards_subnoun(domain, &rest);
    parse_watch_clauses(domain, watch_tail)
}

/// Parses CLI/Web argument tokens into a typed [`S2Command`].
pub fn parse_tokens(tokens: &[String]) -> Result<S2Command, S2Error> {
    if tokens.is_empty() {
        return Ok(S2Command::Help);
    }

    // Check `ask` BEFORE top-level `then` / `also` splitting so natural-language queries
    // containing "then" or "also" are never split as batch combinators.
    if let Some(ask_cmd) = try_parse_ask(tokens) {
        return Ok(ask_cmd);
    }

    if has_top_level_keyword(tokens, "then") {
        let raw_clauses = split_top_level(tokens, "then")?;
        let mut clauses = Vec::with_capacity(raw_clauses.len());
        for slice in raw_clauses {
            clauses.push(parse_concurrent_or_single(slice)?);
        }
        return Ok(S2Command::Batch {
            mode: BatchMode::Sequential,
            clauses,
        });
    }

    parse_concurrent_or_single(tokens)
}

fn try_parse_ask(tokens: &[String]) -> Option<S2Command> {
    let first = tokens.first()?.to_ascii_lowercase();
    if first == "ask" {
        return Some(S2Command::Ask(tokens[1..].join(" ").trim().to_owned()));
    }
    if first == "this" && tokens.get(1).is_some_and(|t| t.eq_ignore_ascii_case("ask")) {
        return Some(S2Command::Ask(tokens[2..].join(" ").trim().to_owned()));
    }
    None
}

fn has_top_level_keyword(tokens: &[String], kw: &str) -> bool {
    let mut depth = 0usize;
    for tok in tokens {
        if tok == "(" {
            depth += 1;
        } else if tok == ")" {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && tok.eq_ignore_ascii_case(kw) {
            return true;
        }
    }
    false
}

fn split_top_level<'a>(tokens: &'a [String], kw: &str) -> Result<Vec<&'a [String]>, S2Error> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;

    for (idx, tok) in tokens.iter().enumerate() {
        if tok == "(" {
            depth += 1;
        } else if tok == ")" {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && tok.eq_ignore_ascii_case(kw) {
            if idx == start {
                return Err(S2Error::Parse {
                    message: format!("empty clause before `{kw}`"),
                    hint: format!("Provide a command on both sides of `{kw}`."),
                });
            }
            parts.push(&tokens[start..idx]);
            start = idx + 1;
        }
    }

    if start >= tokens.len() {
        return Err(S2Error::Parse {
            message: format!("empty clause after `{kw}`"),
            hint: format!("Provide a command on both sides of `{kw}`."),
        });
    }
    parts.push(&tokens[start..]);
    Ok(parts)
}

fn parse_concurrent_or_single(tokens: &[String]) -> Result<S2Command, S2Error> {
    if has_top_level_keyword(tokens, "also") {
        let raw_clauses = split_top_level(tokens, "also")?;
        let mut clauses = Vec::with_capacity(raw_clauses.len());
        for slice in raw_clauses {
            clauses.push(parse_single_clause(slice)?);
        }
        return Ok(S2Command::Batch {
            mode: BatchMode::Concurrent,
            clauses,
        });
    }
    parse_single_clause(tokens)
}

fn parse_single_clause(tokens: &[String]) -> Result<S2Command, S2Error> {
    if tokens.is_empty() {
        return Ok(S2Command::Help);
    }

    let first_low = tokens[0].to_ascii_lowercase();
    if matches!(first_low.as_str(), "help" | "--help" | "-h") {
        return Ok(S2Command::Help);
    }

    // Optional leading target scope `this`
    let slice = if first_low == "this" {
        if tokens.len() == 1 {
            return Ok(S2Command::HostRollup);
        }
        &tokens[1..]
    } else {
        tokens
    };

    let head = slice[0].to_ascii_lowercase();
    let tail = &slice[1..];

    if matches!(head.as_str(), "help" | "--help" | "-h") {
        return Ok(S2Command::Help);
    }

    // Gear-2 Fleet fan-out: `fleet/<host_or_all> <rest...>` (and legacy `lan/<host_or_all>`)
    if let Some(prefix_len) = if head.starts_with("fleet/") {
        Some(6)
    } else if head.starts_with("lan/") {
        Some(4)
    } else {
        None
    } {
        let target_host = slice[0][prefix_len..].trim().to_owned();
        if target_host.is_empty() {
            return Err(S2Error::Parse {
                message: "`fleet/<target>` requires a peer host name or `all`".into(),
                hint: "Try `s2 fleet/all doctor`, `s2 fleet/all packages.updates`, `s2 fleet/all run update.run --dry-run`, or `s2 fleet/test-popos get power`.".into(),
            });
        }
        if tail
            .first()
            .is_some_and(|t| t.eq_ignore_ascii_case("suitable") || t.eq_ignore_ascii_case("recommend"))
        {
            return parse_workload_recommend(target_host, &tail[1..]);
        }
        let inner_cmd = if tail.is_empty() {
            "this".to_owned()
        } else {
            join_shell_tokens(tail)
        };
        return Ok(S2Command::FleetExec {
            target_host,
            inner_cmd,
        });
    }

    if matches!(head.as_str(), "suitable" | "recommend") {
        return parse_workload_recommend("this".to_owned(), tail);
    }

    if head == "snapshot" {
        if tail.len() > 1 {
            return Err(S2Error::Parse {
                message: "`snapshot` accepts at most one optional file path".into(),
                hint: "Try `s2 snapshot` or `s2 snapshot baseline.json`.".into(),
            });
        }
        return Ok(S2Command::Snapshot {
            path: tail.first().cloned(),
        });
    }

    if head == "diff" {
        if tail.len() != 1 {
            return Err(S2Error::Parse {
                message: "`diff` requires a baseline snapshot JSON path".into(),
                hint: "Try `s2 diff baseline.json`.".into(),
            });
        }
        return Ok(S2Command::Diff {
            path: tail[0].clone(),
        });
    }

    if matches!(head.as_str(), "describe" | "schema") {
        if tail.is_empty() {
            return Ok(S2Command::DescribeOverview);
        }
        let target = &tail[0];
        if looks_like_namespace_token(target) {
            let path = parse_namespace_path(target)?;
            return Ok(S2Command::DescribeNamespace(path));
        }
        let domain = CanonicalDomain::parse(target).ok_or_else(|| S2Error::UnknownDomain {
            requested: target.clone(),
        })?;
        return Ok(S2Command::DescribeDomain(domain));
    }

    if head == "get" {
        return parse_namespace_get(tail);
    }
    if head == "set" {
        return parse_namespace_set(tail);
    }
    if head == "run" {
        return parse_namespace_run(tail);
    }
    if head == "ask" {
        return Ok(S2Command::Ask(tail.join(" ").trim().to_owned()));
    }
    if head == "explain" {
        let target = tail.join(" ").trim().to_owned();
        if target.is_empty() {
            return Err(S2Error::Parse {
                message: "`explain` requires a target service or route".into(),
                hint: "Usage: s2 explain <service-or-route>".into(),
            });
        }
        return Ok(S2Command::Explain(target));
    }

    if head == "setup" {
        if tail.is_empty() {
            return Ok(S2Command::Setup { category: None });
        }
        if tail.len() == 1 {
            if let Some(cat) = SetupCategory::parse_str(&tail[0]) {
                return Ok(S2Command::Setup {
                    category: Some(cat),
                });
            }
            return Err(S2Error::Parse {
                message: format!("unknown setup category `{}`", tail[0]),
                hint: "Valid categories: network_fleet (network), privileges (priv), media_desktop (media), daemon.".into(),
            });
        }
        return Err(S2Error::Parse {
            message: "`setup` accepts at most one optional category filter".into(),
            hint: "Try `s2 setup` or `s2 setup network`.".into(),
        });
    }

    if head == "watch" {
        return parse_watch_command(tail);
    }

    // Preserve v1 domain queries with positional keys/clauses. The v2
    // summaries have explicit inventory paths and unambiguous bare reads.
    if !tail.is_empty() && !head.contains(['.', '/', '['])
        && let Some(domain)=CanonicalDomain::parse(&head)
        && matches!(domain,CanonicalDomain::Services|CanonicalDomain::Memory|CanonicalDomain::Storage|CanonicalDomain::Processes|CanonicalDomain::Devices|CanonicalDomain::Metrics|CanonicalDomain::Sockets|CanonicalDomain::Capabilities)
        && !matches!(head.as_str(),"gpu"|"cpu")
    {
        if domain==CanonicalDomain::Services && let Some(action)=try_parse_service_action(tail)? {return Ok(action)}
        if tail[0]=="watch" {return parse_watch_clauses(domain,&tail[1..]).map(S2Command::Watch)}
        if tail.get(1).is_some_and(|s|s=="watch"){
          let mut args=vec![tail[0].clone()];args.extend_from_slice(&tail[2..]);
          return parse_watch_clauses(domain,&args).map(S2Command::Watch);
        }
        if matches!(tail[0].as_str(),"describe"|"schema"){return Ok(S2Command::DescribeDomain(domain))}
        return parse_domain_query(domain,tail).map(S2Command::Query)
    }

    // Bare Tier-0 Capability Namespace: `<ns> [linq_clauses... | mime_hint | describe | watch ...]`
    if looks_like_namespace_token(&slice[0]) {
        let path = parse_namespace_path(&slice[0])?;
        if tail.len() == 1
            && matches!(
                tail[0].to_ascii_lowercase().as_str(),
                "describe" | "schema"
            )
        {
            return Ok(S2Command::DescribeNamespace(path));
        }
        if tail
            .first()
            .is_some_and(|t| t.eq_ignore_ascii_case("watch"))
        {
            if let Some((device_key, direction)) = resolve_spectrum_watch_target(&path)? {
                return parse_spectrum_watch_clauses(device_key, direction, &tail[1..])
                    .map(S2Command::Watch);
            }
            if let Some((monitor_key, is_preview)) = resolve_display_watch_target(&path) {
                return parse_display_watch_clauses(monitor_key, is_preview, &tail[1..])
                    .map(S2Command::Watch);
            }
            if let Some(console_target) = resolve_console_watch_target(&path) {
                return parse_console_watch_clauses(console_target, &tail[1..])
                    .map(S2Command::Watch);
            }
            if let Some(ns_target) = resolve_namespace_watch_target(&path) {
                return parse_namespace_watch_clauses(ns_target, &tail[1..])
                    .map(S2Command::Watch);
            }
        }
        return parse_namespace_get_tail(path, tail);
    }

    let domain = CanonicalDomain::parse(&head).ok_or_else(|| S2Error::UnknownDomain {
        requested: slice[0].clone(),
    })?;
    let effective_tail = strip_lan_cards_subnoun(domain, tail);

    if effective_tail.len() == 1
        && matches!(
            effective_tail[0].to_ascii_lowercase().as_str(),
            "describe" | "schema"
        )
    {
        return Ok(S2Command::DescribeDomain(domain));
    }

    // Suffix `<domain> watch ...` or `<domain> <key> watch ...`
    if effective_tail
        .first()
        .is_some_and(|t| t.eq_ignore_ascii_case("watch"))
    {
        return parse_watch_clauses(domain, &effective_tail[1..]).map(S2Command::Watch);
    }
    if effective_tail
        .get(1)
        .is_some_and(|t| t.eq_ignore_ascii_case("watch"))
        && !is_query_clause_keyword(&effective_tail[0])
    {
        let mut combined = Vec::with_capacity(effective_tail.len() - 1);
        combined.push(effective_tail[0].clone());
        combined.extend_from_slice(&effective_tail[2..]);
        return parse_watch_clauses(domain, &combined).map(S2Command::Watch);
    }

    match domain {
        CanonicalDomain::This => {
            if effective_tail.is_empty() {
                Ok(S2Command::HostRollup)
            } else {
                parse_single_clause(effective_tail)
            }
        }
        CanonicalDomain::Card => Ok(S2Command::Card),
        CanonicalDomain::Doctor => Ok(S2Command::Doctor),
        CanonicalDomain::Services => {
            if let Some(action) = try_parse_service_action(effective_tail)? {
                return Ok(action);
            }
            parse_domain_query(domain, effective_tail).map(S2Command::Query)
        }
        _ => parse_domain_query(domain, effective_tail).map(S2Command::Query),
    }
}

/// Parses a workload `max_age` value accepting either plain integer seconds (`60`, `300`)
/// or a human-friendly duration literal (`60s`, `5m`, `1h`).
pub fn parse_workload_max_age_secs(raw: &str) -> Result<u64, S2Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(S2Error::Parse {
            message: "empty `max_age` value".into(),
            hint: "Specify seconds or a duration like `max_age=60`, `max_age=60s`, or `max_age=5m`."
                .into(),
        });
    }
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Ok(secs);
    }
    let dur = parse_duration(trimmed).map_err(|_| S2Error::Parse {
        message: format!("invalid `max_age` value `{raw}`"),
        hint: "Specify seconds or a duration like `max_age=60`, `max_age=60s`, or `max_age=5m`."
            .into(),
    })?;
    Ok((dur.as_millis() as u64).div_ceil(1000))
}

/// Parses a boolean parameter (`true`|`false`|`1`|`0`|`yes`|`no`|`on`|`off`) for workload options.
pub fn parse_workload_bool(key: &str, raw: &str) -> Result<bool, S2Error> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(S2Error::Parse {
            message: format!("invalid boolean value `{raw}` for `{key}`"),
            hint: format!("Use `{key}=true` or `{key}=false`."),
        }),
    }
}

/// Job length is distinct from evidence age. Parse whole time units exactly,
/// without the watch parser's frequency conversion or floating-point rounding.
fn workload_duration(value: &str) -> Option<u64> {
    let value = value.to_ascii_lowercase();
    let (digits, scale) = match value.as_bytes().last()? {
        b's' => (&value[..value.len()-1], 1),
        b'm' => (&value[..value.len()-1], 60),
        b'h' => (&value[..value.len()-1], 3600),
        b'd' => (&value[..value.len()-1], 86400),
        _ => (value.as_str(), 1),
    };
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds = digits.parse::<u64>().ok()?.checked_mul(scale)?;
    (seconds > 0 && seconds.checked_mul(1000).is_some()).then_some(seconds)
}

fn parse_workload_recommend(target_host: String, args: &[String]) -> Result<S2Command, S2Error> {
    const EXAMPLES_HINT: &str = "Examples: `s2 lan/all suitable inference vram=12GiB ram=16GiB`, `s2 suitable encoding vram=4GiB`, `s2 lan/all suitable build cores=8 ram=16GiB disk=20GiB`.";

    let Some(raw_profile) = args.first() else {
        return Err(S2Error::Parse {
            message: "`suitable` requires a workload profile (`inference`, `encoding`, or `build`)"
                .into(),
            hint: EXAMPLES_HINT.into(),
        });
    };

    let Some(profile) = WorkloadProfile::parse_str(raw_profile) else {
        return Err(S2Error::Parse {
            message: format!(
                "unknown workload profile `{raw_profile}` (expected `inference`, `encoding`, or `build`)"
            ),
            hint: EXAMPLES_HINT.into(),
        });
    };

    let mut spec = WorkloadSpec::for_profile(profile);
    for tok in &args[1..] {
        let Some((raw_key, raw_val)) = tok.split_once('=') else {
            return Err(S2Error::Parse {
                message: format!(
                    "expected `key=value` workload parameter, got `{tok}`"
                ),
                hint: format!(
                    "Supported parameters: vram, ram, cores, disk, duration, max_age, split, allow_unverified. {EXAMPLES_HINT}"
                ),
            });
        };
        let key = raw_key.trim().to_ascii_lowercase();
        let val = raw_val.trim();
        match key.as_str() {
            "vram" => {
                let mb = parse_capacity_mb(val).map_err(|msg| S2Error::Parse {
                    message: format!("invalid `vram` capacity `{val}`: {msg}"),
                    hint: "Use capacities like `vram=12GiB`, `vram=8GB`, or `vram=4096MiB`.".into(),
                })?;
                spec.min_vram_mb = Some(mb);
            }
            "ram" => {
                let mb = parse_capacity_mb(val).map_err(|msg| S2Error::Parse {
                    message: format!("invalid `ram` capacity `{val}`: {msg}"),
                    hint: "Use capacities like `ram=16GiB`, `ram=32GB`, or `ram=8192MiB`.".into(),
                })?;
                spec.min_ram_mb = Some(mb);
            }
            "cores" => {
                let cores: u64 = val.parse().map_err(|_| S2Error::Parse {
                    message: format!("invalid `cores` count `{val}`"),
                    hint: "Specify a non-negative integer CPU core count (e.g. `cores=8`).".into(),
                })?;
                spec.min_cpu_cores = Some(cores);
            }
            "disk" => {
                let mb = parse_capacity_mb(val).map_err(|msg| S2Error::Parse {
                    message: format!("invalid `disk` capacity `{val}`: {msg}"),
                    hint: "Use capacities like `disk=20GiB`, `disk=100GB`, or `disk=10240MiB`."
                        .into(),
                })?;
                spec.min_disk_mb = Some(mb);
            }
            "duration" => {
                let seconds = workload_duration(val).filter(|_| spec.duration_secs.is_none())
                    .ok_or_else(|| S2Error::Parse {
                        message: format!("Invalid or repeated workload duration '{val}'"),
                        hint: "Supply one positive whole duration such as duration=5m, duration=2h or duration=8h.".into(),
                    })?;
                spec.duration_secs = Some(seconds);
            }
            "max_age" => {
                spec.max_evidence_age_secs = parse_workload_max_age_secs(val)?;
            }
            "split" => {
                spec.allow_multi_gpu_split = parse_workload_bool("split", val)?;
            }
            "allow_unverified" => {
                let allow = parse_workload_bool("allow_unverified", val)?;
                spec.require_verified = !allow;
            }
            other => {
                return Err(S2Error::Parse {
                    message: format!("unknown workload parameter `{other}`"),
                    hint: format!(
                        "Supported parameters: vram, ram, cores, disk, duration, max_age, split, allow_unverified. {EXAMPLES_HINT}"
                    ),
                });
            }
        }
    }

    Ok(S2Command::WorkloadRecommend { target_host, spec })
}

fn parse_watch_command(tail: &[String]) -> Result<S2Command, S2Error> {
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

fn parse_namespace_path(raw: &str) -> Result<NamespacePath, S2Error> {
    NamespacePath::parse(raw).map_err(|message| S2Error::Parse {
        message,
        hint: "Use canonical `system.*` paths or Tier-0 monikers (audio, appearance, clock/time, clipboard/clip, power, display, network/net, notify, events/event).".into(),
    })
}

fn parse_namespace_get(tail: &[String]) -> Result<S2Command, S2Error> {
    let Some(raw_ns) = tail.first() else {
        return Err(S2Error::Parse {
            message: "`get` requires a capability namespace path".into(),
            hint: "Try `s2 get audio.volume`, `s2 get clock`, or `s2 capabilities`.".into(),
        });
    };
    let path = parse_namespace_path(raw_ns)?;
    parse_namespace_get_tail(path, &tail[1..])
}

fn parse_namespace_get_tail(path: NamespacePath, tail: &[String]) -> Result<S2Command, S2Error> {
    // Display capture/preview reads delegate options & `as <format>` through `s2_codec()`.
    if let Some((_, is_preview)) = resolve_display_watch_target(&path) {
        let mut opts = if is_preview {
            DisplayCaptureOptions::preview()
        } else {
            DisplayCaptureOptions::default()
        };

        // Support optional positional shorthand (`get screen.capture 320 gray`) before codec decode.
        let mut folded = Vec::with_capacity(tail.len());
        let mut set_width = false;
        let mut set_mode = false;
        let mut idx = 0usize;
        while idx < tail.len() {
            let tok = &tail[idx];
            let low = tok.to_ascii_lowercase();
            if matches!(low.as_str(), "as" | "--as" | "format" | "width" | "--width" | "mode" | "--mode" | "compression" | "--compression")
            {
                folded.push(tok.clone());
                if let Some(val) = tail.get(idx + 1) {
                    if matches!(low.as_str(), "width" | "--width") {
                        set_width = true;
                    } else if matches!(low.as_str(), "mode" | "--mode") {
                        set_mode = true;
                    }
                    folded.push(val.clone());
                    idx += 2;
                } else {
                    idx += 1;
                }
            } else if low.starts_with("width=") || low.starts_with("--width=") {
                set_width = true;
                folded.push(tok.clone());
                idx += 1;
            } else if low.starts_with("mode=") || low.starts_with("--mode=") {
                set_mode = true;
                folded.push(tok.clone());
                idx += 1;
            } else if !is_preview && !set_width && tok.chars().all(|c| c.is_ascii_digit()) {
                folded.push(format!("width={tok}"));
                set_width = true;
                idx += 1;
            } else if !set_mode && DisplayColorMode::parse_str(tok).is_ok() {
                let canonical = DisplayColorMode::parse_str(tok).unwrap().as_str();
                folded.push(format!("mode={canonical}"));
                set_mode = true;
                idx += 1;
            } else {
                folded.push(tok.clone());
                idx += 1;
            }
        }

        let decoded = decode_with_s2_codec("display.capture", DisplayPreviewFrame::schema(), &folded)?;
        if let Some(raw_w) = decoded.clauses.value("width") {
            opts.width = Some(parse_display_width_value(raw_w)?);
        }
        if let Some(raw_m) = decoded.clauses.value("mode") {
            opts.mode = parse_display_mode_value(raw_m)?;
        }
        if let Some(raw_c) = decoded.clauses.value("compression") {
            opts.compression = parse_display_compression_value(raw_c)?;
        }
        let output_format = parse_as_clause(&decoded)?;
        reject_disallowed_clauses(&decoded, &["details", "width", "mode", "compression", "as"])?;

        return Ok(S2Command::NamespaceGet {
            path,
            mime_hint: None,
            query: None,
            details: decoded.clauses.has_flag("details"),
            capture_opts: Some(opts),
            output_format,
        });
    }

    if tail.is_empty() || (tail==["--details"] && s2_spec::manifest::resolve(&path).is_some_and(|n| n.shape==s2_spec::manifest::Shape::Root)) {
        return Ok(S2Command::NamespaceGet {
            path,
            mime_hint: None,
            query: None,
            details: !tail.is_empty(),
            capture_opts: None,
            output_format: None,
        });
    }

    if let Some(n)=s2_spec::manifest::resolve(&path)
        && (path.item_key.is_none() || n.shape==s2_spec::manifest::Shape::Table)
        && let Some((entity,schema))=crate::resources::schema(n.path)
    {
        if let Some(d)=crate::resources::core(n.path)
            && tail.iter().any(|s|s.eq_ignore_ascii_case("having") || s.eq_ignore_ascii_case("without")){
            return parse_domain_query(d,tail).map(S2Command::Query);
        }
        let (query,details,output_format)=parse_schema_query_clauses(entity,schema,tail)?;
        return Ok(S2Command::NamespaceGet{path,mime_hint:None,query:Some(query),details,capture_opts:None,output_format});
    }

    // Typed namespace collections delegate full Shell-Native LINQ + `as <format>` to `s2_codec()`.
    if path.item_key.is_none()
        && let Some(schema) = namespace_collection_schema(&path.canonical)
    {
        let (wire_query, details, output_format) =
            parse_schema_query_clauses(&path.canonical, schema, tail)?;
        return Ok(S2Command::NamespaceGet {
            path,
            mime_hint: None,
            query: Some(wire_query),
            details,
            capture_opts: None,
            output_format,
        });
    }

    // Scalar/subtree/blob namespace reads accept optional `details`, `as <format>`, and/or a MIME hint.
    let mut details = false;
    let mut mime_hint: Option<String> = None;
    let mut output_format: Option<S2OutputFormat> = None;
    let mut idx = 0usize;

    while idx < tail.len() {
        let tok = &tail[idx];
        let low = tok.to_ascii_lowercase();
        if matches!(low.as_str(), "details" | "--details") {
            details = true;
            idx += 1;
        } else if matches!(low.as_str(), "as" | "--as" | "format") {
            idx += 1;
            let val = tail.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires an output format or MIME type"),
                hint: "Example: `s2 get clipboard as image/png` or `as json`.".into(),
            })?;
            let fmt = S2OutputFormat::parse(val)?;
            output_format = Some(fmt);
            if mime_hint.is_none()
                && matches!(
                    fmt,
                    S2OutputFormat::ImagePng
                        | S2OutputFormat::ImageJpeg
                        | S2OutputFormat::TextPlain
                        | S2OutputFormat::TextAnsi
                )
            {
                mime_hint = Some(fmt.as_mime().to_owned());
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("as=")
            .or_else(|| tok.strip_prefix("--as="))
            .or_else(|| tok.strip_prefix("format="))
        {
            let fmt = S2OutputFormat::parse(val)?;
            output_format = Some(fmt);
            if mime_hint.is_none()
                && matches!(
                    fmt,
                    S2OutputFormat::ImagePng
                        | S2OutputFormat::ImageJpeg
                        | S2OutputFormat::TextPlain
                        | S2OutputFormat::TextAnsi
                )
            {
                mime_hint = Some(fmt.as_mime().to_owned());
            }
            idx += 1;
        } else if low == "--mime" {
            idx += 1;
            let val = tail.get(idx).ok_or_else(|| S2Error::Parse {
                message: "`--mime` requires a media type value".into(),
                hint: "Example: `s2 get clipboard --mime image/png`.".into(),
            })?;
            mime_hint = Some(val.clone());
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("--mime=")
            .or_else(|| tok.strip_prefix("mime="))
        {
            if val.trim().is_empty() {
                return Err(S2Error::Parse {
                    message: "empty MIME hint value".into(),
                    hint: "Example: `s2 get clipboard image/png`.".into(),
                });
            }
            mime_hint = Some(val.trim().to_owned());
            idx += 1;
        } else if mime_hint.is_none() && !tok.starts_with('-') {
            mime_hint = Some(tok.clone());
            idx += 1;
        } else {
            return Err(S2Error::Parse {
                message: format!("unexpected token `{tok}` for `get {}`", path.canonical),
                hint: format!("Inspect usage with `s2 describe {}`.", path.canonical),
            });
        }
    }

    Ok(S2Command::NamespaceGet {
        path,
        mime_hint,
        query: None,
        details,
        capture_opts: None,
        output_format,
    })
}

fn parse_namespace_set(tail: &[String]) -> Result<S2Command, S2Error> {
    let Some(raw_ns) = tail.first() else {
        return Err(S2Error::Parse {
            message: "`set` requires a capability namespace path and value".into(),
            hint: "Example: `s2 set audio.volume 0.5` or `s2 set appearance.theme dark`.".into(),
        });
    };
    let path = parse_namespace_path(raw_ns)?;
    let mut dry_run = false;
    let mut args = Vec::new();
    for tok in &tail[1..] {
        if is_dry_run_flag(tok) {
            dry_run = true;
        } else {
            args.push(tok.clone());
        }
    }
    if args.is_empty() {
        return Err(S2Error::Parse {
            message: format!("`set {}` requires at least one value argument", path.canonical),
            hint: format!("Inspect parameters with `s2 describe {}`.", path.canonical),
        });
    }
    Ok(S2Command::NamespaceSet {
        path,
        args,
        dry_run,
    })
}

fn parse_namespace_run(tail: &[String]) -> Result<S2Command, S2Error> {
    let Some(raw_ns) = tail.first() else {
        return Err(S2Error::Parse {
            message: "`run` requires an executable capability action path".into(),
            hint: "Example: `s2 run clock.sync ntp.service.org --dry-run` or `s2 run clipboard.clear`.".into(),
        });
    };
    let path = parse_namespace_path(raw_ns)?;
    let mut dry_run = false;
    let mut args = Vec::new();
    for tok in &tail[1..] {
        if is_dry_run_flag(tok) {
            dry_run = true;
        } else {
            args.push(tok.clone());
        }
    }
    Ok(S2Command::NamespaceRun {
        path,
        args,
        dry_run,
    })
}

fn parse_schema_query_clauses(
    entity: &str,
    schema: &'static Schema,
    tokens: &[String],
) -> Result<(WireQuery, bool, Option<S2OutputFormat>), S2Error> {
    let decoded = decode_with_s2_codec(entity, schema, tokens)?;
    reject_disallowed_clauses(&decoded, &["details", "as"])?;
    let output_format = parse_as_clause(&decoded)?;
    Ok((
        decoded.query.clone(),
        decoded.clauses.has_flag("details"),
        output_format,
    ))
}

fn strip_lan_cards_subnoun(domain: CanonicalDomain, tail: &[String]) -> &[String] {
    if domain == CanonicalDomain::Lan
        && tail
            .first()
            .is_some_and(|t| t.eq_ignore_ascii_case("cards") || t.eq_ignore_ascii_case("card"))
    {
        &tail[1..]
    } else {
        tail
    }
}

fn join_shell_tokens(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|tok| {
            if tok.contains(char::is_whitespace) || tok.contains(['"', '\'']) || tok.is_empty() {
                let escaped = tok.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{escaped}\"")
            } else {
                tok.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_dry_run_flag(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "--dry-run" | "dry-run" | "dry_run" | "--plan" | "plan"
    )
}

/// Supports both `[this] service <id> <verb> [--dry-run|plan]` and `[this] service <verb> <id> [--dry-run|plan]`.
fn try_parse_service_action(tail: &[String]) -> Result<Option<S2Command>, S2Error> {
    if tail.is_empty() || is_query_clause_keyword(&tail[0]) {
        return Ok(None);
    }

    let mut dry_run = false;
    let mut positional = Vec::new();
    for tok in tail {
        if is_dry_run_flag(tok) {
            dry_run = true;
        } else {
            positional.push(tok.as_str());
        }
    }

    if positional.len() == 1 && ServiceVerb::parse(positional[0]).is_some() {
        return Err(S2Error::Parse {
            message: format!("service verb `{}` requires a service id", positional[0]),
            hint: format!("Try `s2 service <id> {} --dry-run`.", positional[0]),
        });
    }

    if positional.len() == 2 {
        if let Some(verb) = ServiceVerb::parse(positional[0]) {
            return Ok(Some(S2Command::ServiceAction {
                id: positional[1].to_owned(),
                verb,
                dry_run,
            }));
        }
        if let Some(verb) = ServiceVerb::parse(positional[1]) {
            return Ok(Some(S2Command::ServiceAction {
                id: positional[0].to_owned(),
                verb,
                dry_run,
            }));
        }
    }

    if dry_run && positional.len() != 2 {
        return Err(S2Error::Parse {
            message: "service mutation requires `<id>` and `<start|stop|restart|enable|disable>`"
                .into(),
            hint: "Try `s2 service Spooler restart --dry-run`.".into(),
        });
    }

    Ok(None)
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

fn resolve_spectrum_watch_target(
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

fn parse_spectrum_watch_clauses(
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

fn resolve_display_watch_target(path: &NamespacePath) -> Option<(Option<String>, bool)> {
    path.display_capture_target()
        .map(|(monitor_key, is_preview)| (monitor_key.map(str::to_owned), is_preview))
}

fn parse_display_width_value(raw: &str) -> Result<u32, S2Error> {
    let parsed: u32 = raw.trim().parse().map_err(|_| S2Error::Parse {
        message: format!("invalid display `width` value `{raw}`"),
        hint: "Specify an integer width between 32 and 3840 pixels (e.g. `width=320`).".into(),
    })?;
    DisplayCaptureOptions::validate_width(parsed).map_err(|message| S2Error::Parse {
        message,
        hint: "Specify an integer width between 32 and 3840 pixels (e.g. `width=320`).".into(),
    })
}

fn parse_display_mode_value(raw: &str) -> Result<DisplayColorMode, S2Error> {
    DisplayColorMode::parse_str(raw).map_err(|message| S2Error::Parse {
        message,
        hint: "Supported modes: rgb | gray (e.g. `mode=rgb`, `mode=gray`).".into(),
    })
}

fn parse_display_compression_value(raw: &str) -> Result<DisplayCompression, S2Error> {
    DisplayCompression::parse_str(raw).map_err(|message| S2Error::Parse {
        message,
        hint: "Supported compression: auto | lossless | lossy | none (e.g. `compression=auto`)."
            .into(),
    })
}

fn parse_display_watch_clauses(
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

fn resolve_console_watch_target(path: &NamespacePath) -> Option<ConsoleWatchTarget> {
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

fn parse_console_watch_clauses(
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

fn resolve_namespace_watch_target(path: &NamespacePath) -> Option<NamespaceWatchTarget> {
    if path.item_key.is_some() {
        return None;
    }
    let target=s2_spec::manifest::lookup(&path.canonical)
        .filter(|n|matches!(n.path,"system.audio.inventory"|"system.audio.playback.inventory"|"system.audio.recording.inventory"|"system.display.inventory"|"system.console.inventory"|"system.clipboard.content"|"system.clipboard.formats"|"system.condition.inventory"))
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

fn parse_namespace_watch_clauses(
    target: NamespaceWatchTarget,
    tokens: &[String],
) -> Result<WatchSpec, S2Error> {
    let watch_schema = if target.canonical == "system.events" {
        Some(SystemEventRecord::schema())
    } else {
        namespace_collection_schema(target.fetch_canonical())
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

fn parse_watch_clauses(domain: CanonicalDomain, tokens: &[String]) -> Result<WatchSpec, S2Error> {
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

fn parse_domain_query(domain: CanonicalDomain, tokens: &[String]) -> Result<DomainQuery, S2Error> {
    let schema = schema_for_domain(domain).ok_or_else(|| S2Error::Query {
        domain: domain.name().to_owned(),
        message: format!("domain `{}` does not accept row queries", domain.name()),
        hint: "Use `s2 this`, `s2 card`, or `s2 doctor` directly.".into(),
    })?;
    let domain_name = domain.name();

    let mut details = false;
    let mut point_key: Option<String> = None;
    let mut idx = 0usize;

    // Optional leading `[details]` and `[<point_key>]` in either order before query clauses.
    while idx < tokens.len() {
        let low = tokens[idx].to_ascii_lowercase();
        if matches!(low.as_str(), "details" | "--details") {
            details = true;
            idx += 1;
        } else if point_key.is_none() && !is_query_clause_keyword(&tokens[idx]) {
            point_key = Some(tokens[idx].clone());
            idx += 1;
        } else {
            break;
        }
    }

    let mut clauses = tokens[idx..].to_vec();
    let mut negated = false;
    if let Some(i) = clauses.windows(2).position(|pair| pair[0].eq_ignore_ascii_case("without")
        && subcollection_schema(&pair[1]).0.is_some()) {
        clauses[i] = "having".into();
        negated = true;
    }
    let decoded = decode_with_s2_codec(domain_name, schema, &clauses)?;
    reject_disallowed_clauses(&decoded, &["details", "having", "as"])?;

    details |= decoded.clauses.has_flag("details");
    let output_format = parse_as_clause(&decoded)?;
    let mut wire_query = decoded.query.clone();
    let mut having: Option<HavingClause> = None;

    for nested in decoded.clauses.nested_all("having") {
        match (domain, nested.target.as_str()) {
            (CanonicalDomain::Memory, "memory") if !negated => {
                // `memory having pools where ...` scopes directly onto MemoryPool.
                if let Some(sub_filter) = nested.query.query.filter.clone() {
                    wire_query.filter = match wire_query.filter.take() {
                        Some(existing) => Some(WireFilter::And {
                            and: vec![existing, sub_filter],
                        }),
                        None => Some(sub_filter),
                    };
                }
            }
            (CanonicalDomain::Devices, "exports")
            | (CanonicalDomain::Services, "dependencies" | "processes")
            | (CanonicalDomain::Processes, "sockets") => {
                having = Some(HavingClause {
                    negated,
                    subcollection: nested.target.clone(),
                    wire_query: nested.query.query.clone(),
                });
            }
            (CanonicalDomain::Memory, other) => {
                return Err(S2Error::Query {
                    domain: domain_name.to_owned(),
                    message: format!("unknown sub-collection `{other}` on `memory`"),
                    hint: "Valid sub-collections for `memory`: pools.".into(),
                });
            }
            (CanonicalDomain::Devices, other) => {
                return Err(S2Error::Query {
                    domain: domain_name.to_owned(),
                    message: format!("unknown sub-collection `{other}` on `devices`"),
                    hint: "Valid sub-collections for `devices`: exports.".into(),
                });
            }
            (CanonicalDomain::Services, other) => {
                return Err(S2Error::Query {
                    domain: domain_name.to_owned(),
                    message: format!("unknown sub-collection `{other}` on `services`"),
                    hint: "Valid sub-collections for `services`: dependencies, processes.".into(),
                });
            }
            (_, other) => {
                return Err(S2Error::Query {
                    domain: domain_name.to_owned(),
                    message: format!(
                        "domain `{domain_name}` does not have sub-collection `{other}`"
                    ),
                    hint: "Only `memory` (`having pools`), `devices` (`having exports`), services (dependencies or processes) and processes (sockets) support `having`."
                        .into(),
                });
            }
        }
    }

    Ok(DomainQuery {
        domain,
        details,
        point_key,
        having,
        wire_query,
        output_format,
    })
}

fn parse_as_clause(decoded: &DecodedQuery) -> Result<Option<S2OutputFormat>, S2Error> {
    decoded
        .clauses
        .value("as")
        .map(S2OutputFormat::parse)
        .transpose()
}

fn reject_disallowed_clauses(decoded: &DecodedQuery, allowed: &[&str]) -> Result<(), S2Error> {
    decoded.clauses.reject_unhandled(allowed).map_err(|message| S2Error::Parse {
        message,
        hint: format!("Supported host clauses here: {}", allowed.join(", ")),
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

/// Expand shell-only syntax before decoding. The cached plan contains no caller grants.
fn decode_with_s2_codec(
    entity: &str,
    schema: &'static Schema,
    tokens: &[String],
) -> Result<Arc<DecodedQuery>, S2Error> {
    let prepared = prepare_s2_query_string(entity, schema, tokens);
    s2_codec()
        .scoped("s2-shell", crate::codec::current_policy_epoch())
        .decode_for(entity, &prepared)
        .map_err(codec_err_to_s2)
}

fn prepare_s2_query_string(entity: &str, schema: &'static Schema, tokens: &[String]) -> String {
    let mut out: Vec<String> = Vec::with_capacity(tokens.len() + 8);
    let mut idx = 0usize;

    while idx < tokens.len() {
        let tok = &tokens[idx];
        let low = tok.to_ascii_lowercase();

        if low == "where" {
            idx += 1;
            let end = scan_clause_end(tokens, idx);
            out.push("where".into());
            out.extend(normalize_where_slice(entity, schema, &tokens[idx..end]));
            idx = end;
            continue;
        }

        // `having <subcol> [where <expr> | (...)]` -> parenthesize unparenthesized `where`
        //    so trailing outer clauses (`orderby`, `where`, `as`, ...) stay on the outer entity.
        if low == "having" {
            out.push("having".into());
            idx += 1;
            let Some(sub_tok) = tokens.get(idx) else {
                continue;
            };
            out.push(format_codec_token(sub_tok));
            idx += 1;

            let (sub_entity, sub_schema) = subcollection_schema(sub_tok);
            if tokens.get(idx).is_some_and(|t| t == "(") {
                let close = find_matching_close_paren(tokens, idx);
                let inner = &tokens[idx + 1..close];
                out.push("(".into());
                if let Some((e, s)) = sub_entity.zip(sub_schema) {
                    out.push(prepare_s2_query_string(e, s, inner));
                } else {
                    out.extend(inner.iter().map(|t| format_codec_token(t)));
                }
                out.push(")".into());
                idx = (close + 1).min(tokens.len());
            } else if tokens.get(idx).is_some_and(|t| t.eq_ignore_ascii_case("where")) {
                idx += 1;
                let end = scan_clause_end(tokens, idx);
                out.push("(".into());
                out.push("where".into());
                if let Some((e, s)) = sub_entity.zip(sub_schema) {
                    out.extend(normalize_where_slice(e, s, &tokens[idx..end]));
                } else {
                    out.extend(tokens[idx..end].iter().map(|t| format_codec_token(t)));
                }
                out.push(")".into());
                idx = end;
            }
            continue;
        }

        // Keep field separators visible to the codec even inside one shell argument.
        let order = matches!(low.as_str(), "orderby" | "order_by" | "sortby" | "sort_by");
        if order || matches!(low.as_str(), "select" | "fields" | "group_by" | "groupby") {
            out.push(if order { "orderby".into() } else { low });
            idx += 1;
            // In first sort position `count` names a measure, never a terminal.
            if order && tokens.get(idx).is_some_and(|t| t.eq_ignore_ascii_case("count")) {
                out.push(r#""count""#.into());
                idx += 1;
            }
            while idx < tokens.len() && !is_query_clause_keyword(&tokens[idx]) {
                for field in tokens[idx].split(',').map(str::trim).filter(|f| !f.is_empty()) {
                    out.push(if order && field.eq_ignore_ascii_case("ascending") {
                        "asc".into()
                    } else if order && field.eq_ignore_ascii_case("descending") {
                        "desc".into()
                    } else {
                        format_codec_token(field)
                    });
                }
                idx += 1;
            }
            continue;
        }

        // Space-separated KV host clauses (`width 256`, `--mode gray`, `compression lossy`, `bins 16`, `layout stereo`, `channels stereo`)
        if let Some(canon_kv) = normalize_kv_clause_name(&low)
            && let Some(val_tok) = tokens.get(idx + 1)
        {
            let norm_val = normalize_kv_clause_value(canon_kv, val_tok);
            out.push(format!("{canon_kv}={}", format_codec_token(&norm_val)));
            idx += 2;
            continue;
        }

        // Inline `key=value` KV aliases (e.g. `mode=grey`, `compression=jpg`, `layout=2.0`)
        if let Some((lhs, rhs)) = tok.split_once('=')
            && let Some(canon_kv) = normalize_kv_clause_name(&lhs.to_ascii_lowercase())
        {
            let norm_val = normalize_kv_clause_value(canon_kv, rhs);
            out.push(format!("{canon_kv}={}", format_codec_token(&norm_val)));
            idx += 1;
            continue;
        }

        // KeywordValue (`as <fmt>`, `every <dur>`, `within <dur>`): keep next token untouched
        if matches!(
            low.as_str(),
            "as" | "--as"
                | "format"
                | "every"
                | "--every"
                | "interval"
                | "within"
                | "--within"
                | "timeout"
                | "for"
        ) {
            out.push(tok.clone());
            if let Some(val) = tokens.get(idx + 1) {
                out.push(format_codec_token(val));
                idx += 2;
            } else {
                idx += 1;
            }
            continue;
        }

        out.push(format_codec_token(tok));
        idx += 1;
    }

    out.join(" ")
}

fn subcollection_schema(sub: &str) -> (Option<&'static str>, Option<&'static Schema>) {
    match sub.to_ascii_lowercase().as_str() {
        "pools" | "memory" => (Some("memory"), Some(MemoryPool::schema())),
        "exports" => (Some("exports"), Some(DeviceExport::schema())),
        "sockets" => (Some("sockets"), Some(SocketBinding::schema())),
        "processes" => (Some("processes"), Some(ProcessRecord::schema())),
        "dependencies" | "deps" => (Some("services.dependencies"), Some(ServiceDependency::schema())),
        _ => (None, None),
    }
}

fn normalize_kv_clause_name(low: &str) -> Option<&'static str> {
    match low {
        "width" | "--width" => Some("width"),
        "mode" | "--mode" => Some("mode"),
        "compression" | "--compression" => Some("compression"),
        "bins" | "--bins" => Some("bins"),
        "layout" | "--layout" => Some("layout"),
        "channels" | "--channels" => Some("channels"),
        "gain" | "--gain" => Some("gain"),
        "hw" | "--hw" => Some("hw"),
        "bitrate" | "--bitrate" => Some("bitrate"),
        "audio" | "--audio" => Some("audio"),
        "video" | "--video" => Some("video"),
        "loop" | "--loop" => Some("loop"),
        _ => None,
    }
}

fn normalize_kv_clause_value(clause: &str, raw: &str) -> String {
    match clause {
        "mode" => DisplayColorMode::parse_str(raw)
            .map(|m| m.as_str().to_owned())
            .unwrap_or_else(|_| raw.to_owned()),
        "compression" => DisplayCompression::parse_str(raw)
            .map(|c| c.as_str().to_owned())
            .unwrap_or_else(|_| raw.to_owned()),
        "layout" | "channels" => AudioChannelLayout::parse_str(raw)
            .map(|l| l.as_str().to_owned())
            .unwrap_or_else(|_| raw.to_owned()),
        "hw" => HardwareAccel::parse_str(raw)
            .map(|h| h.as_str().to_owned())
            .unwrap_or_else(|_| raw.to_owned()),
        _ => raw.to_owned(),
    }
}

fn scan_clause_end(tokens: &[String], start: usize) -> usize {
    let mut end = start;
    let mut depth = 0usize;
    while end < tokens.len() {
        let tok = &tokens[end];
        if tok == "(" {
            depth += 1;
        } else if tok == ")" {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && is_query_clause_keyword(tok) {
            break;
        }
        end += 1;
    }
    end
}

fn find_matching_close_paren(tokens: &[String], open_idx: usize) -> usize {
    let mut depth = 0usize;
    for (i, tok) in tokens.iter().enumerate().skip(open_idx) {
        if tok == "(" {
            depth += 1;
        } else if tok == ")" {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
    }
    tokens.len()
}

fn normalize_where_slice(entity: &str, schema: &'static Schema, slice: &[String]) -> Vec<String> {
    // Expand quoted grouped expressions & split glued leading/trailing parens.
    let mut flat: Vec<String> = Vec::with_capacity(slice.len());
    for raw in slice {
        if (raw.starts_with('(') || raw.ends_with(')'))
            && raw.contains(char::is_whitespace)
            && !raw.contains('\\')
            && let Ok(sub) = tokenize_command_str(raw)
        {
            flat.extend(sub);
            continue;
        }
        let mut s = raw.as_str();
        while let Some(rest) = s.strip_prefix('(')
            && !rest.is_empty()
        {
            flat.push("(".into());
            s = rest;
        }
        let mut trailing_closes = 0usize;
        while s.ends_with(')') && s.len() > 1 {
            let opens = s.chars().filter(|&c| c == '(').count();
            let closes = s.chars().filter(|&c| c == ')').count();
            if closes > opens {
                s = &s[..s.len() - 1];
                trailing_closes += 1;
            } else {
                break;
            }
        }
        flat.push(s.to_owned());
        for _ in 0..trailing_closes {
            flat.push(")".into());
        }
    }

    let mut out = Vec::with_capacity(flat.len() + 4);
    let mut i = 0usize;

    while i < flat.len() {
        let tok = &flat[i];
        let low = tok.to_ascii_lowercase();

        if tok == "(" || tok == ")" {
            out.push(tok.clone());
            i += 1;
            continue;
        }
        if low == "and" || tok == "&&" {
            out.push("and".into());
            i += 1;
            continue;
        }
        if low == "or" || tok == "||" {
            out.push("or".into());
            i += 1;
            continue;
        }
        if low == "not" || tok == "!" {
            out.push("not".into());
            i += 1;
            continue;
        }

        // Case 1: Inline operator (`field=val`, `port.connector=usb-c`, `available_mb>=6144`)
        if let Some((lhs, op_str, rhs)) = split_inline_op_str(tok) {
            if !rhs.is_empty() {
                out.push(format!("{lhs}{op_str}{}", format_codec_token(rhs)));
                i += 1;
                continue;
            } else if let Some(value) = flat.get(i + 1) {
                out.push(format!("{lhs}{op_str}{}", format_codec_token(value)));
                i += 2;
                continue;
            }
        }

        // Case 2: Spaced predicate `<field> <op> [<value>]`
        let next_op = flat.get(i + 1).and_then(|t| map_word_op(t, flat.get(i + 2)));
        if let Some((mapped_op, kind)) = next_op {
            out.push(format_codec_token(tok));
            out.push(mapped_op.to_owned());
            i += 2;

            match kind {
                OpArity::Unary => {}
                OpArity::IsNullKeyword => {
                    // Consumed `is`; keep following `null` or `not null` verbatim.
                }
                OpArity::Binary => {
                    if let Some(val_tok) = flat.get(i) {
                        out.push(format_codec_token(val_tok));
                        i += 1;
                    }
                }
                OpArity::InList => {
                    if flat.get(i).is_some_and(|t| t == "(") {
                        out.push("(".into());
                        i += 1;
                        while i < flat.len() {
                            if flat[i] == ")" {
                                out.push(")".into());
                                i += 1;
                                break;
                            }
                            emit_in_piece(&flat[i], &mut out);
                            i += 1;
                        }
                    } else if let Some(list_tok) = flat.get(i) {
                        emit_in_piece(list_tok, &mut out);
                        i += 1;
                        while flat.get(i).is_some_and(|t| t == ",") {
                            out.push(",".into());
                            i += 1;
                            if let Some(item) = flat.get(i) {
                                emit_in_piece(item, &mut out);
                                i += 1;
                            }
                        }
                    }
                }
            }
            continue;
        }

        // Case 3: Bare boolean column (`bus.bottlenecked`, `bottlenecked`, `crashed`, `primary`, `connected`)
        if let Ok((canon_field, col)) = resolve_schema_column(schema, entity, tok)
            && col.ty == ColType::Bool
        {
            out.push(format!("{canon_field}=true"));
            i += 1;
            continue;
        }

        out.push(format_codec_token(tok));
        i += 1;
    }

    out
}

#[derive(Clone, Copy)]
enum OpArity {
    Unary,
    Binary,
    InList,
    IsNullKeyword,
}

fn map_word_op(op_tok: &str, after_tok: Option<&String>) -> Option<(&'static str, OpArity)> {
    match op_tok.to_ascii_lowercase().as_str() {
        "=" | "==" | "eq" | "-eq" => Some(("=", OpArity::Binary)),
        "!=" | "<>" | "ne" | "-ne" | "isnot" => Some(("!=", OpArity::Binary)),
        ">" | "gt" | "-gt" => Some(("gt", OpArity::Binary)),
        ">=" | "ge" | "gte" | "-ge" => Some(("ge", OpArity::Binary)),
        "<" | "lt" | "-lt" => Some(("lt", OpArity::Binary)),
        "<=" | "le" | "lte" | "-le" => Some(("le", OpArity::Binary)),
        "contains" | "has" | "like" | "icontains" | "ilike" => Some(("contains", OpArity::Binary)),
        "startswith" | "starts_with" | "istartswith" | "istarts_with" => {
            Some(("starts_with", OpArity::Binary))
        }
        "endswith" | "ends_with" | "iendswith" | "iends_with" => {
            Some(("ends_with", OpArity::Binary))
        }
        "ieq" => Some(("ieq", OpArity::Binary)),
        "in" => Some(("in", OpArity::InList)),
        "isnull" | "is_null" => Some(("is_null", OpArity::Unary)),
        "isnotnull" | "is_not_null" => Some(("is_not_null", OpArity::Unary)),
        "is" => {
            if after_tok.is_some_and(|t| {
                t.eq_ignore_ascii_case("null") || t.eq_ignore_ascii_case("not")
            }) {
                Some(("is", OpArity::IsNullKeyword))
            } else {
                Some(("=", OpArity::Binary))
            }
        }
        _ => None,
    }
}

fn split_inline_op_str(tok: &str) -> Option<(&str, &str, &str)> {
    let bytes = tok.as_bytes();
    for i in 1..bytes.len() {
        let two = bytes.get(i..i + 2);
        let (op, len) = match two {
            Some(b"==") => ("==", 2),
            Some(b"!=") => ("!=", 2),
            Some(b"<>") => ("!=", 2),
            Some(b">=") => (">=", 2),
            Some(b"<=") => ("<=", 2),
            _ => match bytes[i] {
                b'=' => ("=", 1),
                b'>' => (">", 1),
                b'<' => ("<", 1),
                b'~' => ("~", 1),
                _ => continue,
            },
        };
        return Some((&tok[..i], op, &tok[i + len..]));
    }
    None
}

fn emit_in_piece(tok: &str, out: &mut Vec<String>) {
    for (idx, piece) in tok.split(',').enumerate() {
        if idx > 0 {
            out.push(",".into());
        }
        if !piece.is_empty() || tok.is_empty() {
            out.push(format_codec_token(piece));
        }
    }
}

fn format_codec_token(tok: &str) -> String {
    if tok.is_empty()
        || tok
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | ',' | '"' | '\''))
    {
        let escaped = tok.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        tok.to_owned()
    }
}

fn is_query_clause_keyword(tok: &str) -> bool {
    let low = tok.to_ascii_lowercase();
    if let Some((lhs, _)) = low.split_once('=')
        && normalize_kv_clause_name(lhs).is_some()
    {
        return true;
    }
    matches!(
        low.as_str(),
        "where"
            | "groupby"
            | "group_by"
            | "aggregate"
            | "per_group"
            | "page"
            | "cursor"
            | "having"
            | "without"
            | "orderby"
            | "order_by"
            | "sortby"
            | "sort_by"
            | "distinct"
            | "skip"
            | "offset"
            | "take"
            | "limit"
            | "top"
            | "select"
            | "fields"
            | "count"
            | "exists"
            | "details"
            | "--details"
            | "as"
            | "--as"
            | "format"
            | "within"
            | "--within"
            | "timeout"
            | "for"
            | "every"
            | "--every"
            | "interval"
            | "--no-initial"
            | "no-initial"
            | "no_initial"
            | "--changes-only"
            | "changes-only"
            | "changes_only"
            | "--width"
            | "--mode"
            | "--compression"
            | "--bins"
            | "--layout"
            | "--channels"
            | "--gain"
            | "--hw"
            | "--bitrate"
            | "--audio"
            | "--video"
            | "--loop"
    )
}

fn is_watch_clause_keyword(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "where"
            | "select"
            | "fields"
            | "take"
            | "limit"
            | "top"
            | "within"
            | "--within"
            | "timeout"
            | "for"
            | "every"
            | "--every"
            | "interval"
            | "as"
            | "--as"
            | "format"
            | "--no-initial"
            | "no-initial"
            | "no_initial"
            | "--changes-only"
            | "changes-only"
            | "changes_only"
    )
}

// ============================================================================
// Schema Column Resolution (Aliases + Unambiguous Leaf Suffixes)
// ============================================================================

/// Resolves a user field name against `schema`:
/// 1. `pid` -> `id` on `processes`; `target` -> `target_id` & `service` -> `service_id` on `services.dependencies`
/// 2. Exact case-insensitive dot-path match (e.g. `port.connector`)
/// 3. Unambiguous leaf suffix match (e.g. `connector` -> `port.connector`, `bottlenecked` -> `bus.bottlenecked`)
pub fn resolve_schema_column(
    schema: &'static Schema,
    domain: &str,
    raw_field: &str,
) -> Result<(String, &'static ColumnDef), S2Error> {
    let trimmed = raw_field.trim();
    if trimmed.is_empty() {
        return Err(S2Error::Query {
            domain: domain.to_owned(),
            message: "empty field name".into(),
            hint: format!("Valid fields for `{domain}`: {}", valid_fields_hint(schema)),
        });
    }

    let entity = if domain == "services.dependencies" {
        "dependencies"
    } else {
        domain
    };
    let candidate = crate::codec::COLUMN_ALIASES
        .iter()
        .find(|(name, alias, _)| entity == *name && alias.eq_ignore_ascii_case(trimmed))
        .map_or(trimmed, |&(_, _, field)| field);

    // 1. Exact path match
    for col in &schema.columns {
        let full = col.path.join(".");
        if full.eq_ignore_ascii_case(candidate) {
            return Ok((full, col));
        }
    }

    // 2. Unambiguous leaf suffix match
    let mut leaf_matches: Vec<(String, &'static ColumnDef)> = Vec::new();
    for col in &schema.columns {
        if col
            .path
            .last()
            .is_some_and(|leaf| leaf.eq_ignore_ascii_case(candidate))
        {
            leaf_matches.push((col.path.join("."), col));
        }
    }

    match leaf_matches.len() {
        1 => Ok(leaf_matches.pop().unwrap()),
        n if n > 1 => {
            let options = leaf_matches
                .iter()
                .map(|(p, _)| p.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Err(S2Error::Query {
                domain: domain.to_owned(),
                message: format!("ambiguous field `{trimmed}`"),
                hint: format!("Use a full path: {options}"),
            })
        }
        _ => Err(S2Error::Query {
            domain: domain.to_owned(),
            message: format!("unknown field `{trimmed}`"),
            hint: format!("Valid fields for `{domain}`: {}", valid_fields_hint(schema)),
        }),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_duration_supports_hz_and_fps_cadences() {
        assert_eq!(parse_duration("15hz").unwrap(), Duration::from_micros(66_667));
        assert_eq!(parse_duration("30hz").unwrap(), Duration::from_micros(33_333));
        assert_eq!(parse_duration("60hz").unwrap(), Duration::from_micros(16_667));
        assert_eq!(parse_duration("60Hz").unwrap(), Duration::from_micros(16_667));
        assert_eq!(parse_duration("120hz").unwrap(), Duration::from_micros(8_333));
        assert_eq!(parse_duration("30fps").unwrap(), Duration::from_micros(33_333));
        assert_eq!(parse_duration("30FPS").unwrap(), Duration::from_micros(33_333));
        assert_eq!(parse_duration("0.5hz").unwrap(), Duration::from_secs(2));
        assert_eq!(parse_duration("240hz").unwrap(), Duration::from_micros(4_167));
    }

    #[test]
    fn parse_duration_rejects_invalid_frequencies() {
        let zero = parse_duration("0hz").unwrap_err();
        assert!(matches!(zero, S2Error::Parse { .. }));

        let neg = parse_duration("-30hz").unwrap_err();
        assert!(matches!(neg, S2Error::Parse { .. }));

        let too_high = parse_duration("241hz").unwrap_err();
        assert!(matches!(too_high, S2Error::Parse { .. }));

        let zero_fps = parse_duration("0fps").unwrap_err();
        assert!(matches!(zero_fps, S2Error::Parse { .. }));

        let bad_unit = parse_duration("60").unwrap_err();
        match bad_unit {
            S2Error::Parse { hint, .. } => assert!(hint.contains("hz")),
            other => panic!("expected parse error, got {other:?}"),
        }
    }

    #[test]
    fn parse_display_watch_with_hz_cadence() {
        let cmd = parse_command_str("watch screen.capture width=320 every 60hz").unwrap();
        match cmd {
            S2Command::Watch(spec) => {
                assert_eq!(spec.interval, Duration::from_micros(16_667));
                let disp = spec.display.expect("display target");
                assert_eq!(disp.monitor_key, None);
                assert!(!disp.is_preview);
            }
            other => panic!("expected Watch command, got {other:?}"),
        }

        let keyed = parse_command_str("watch screen.capture/mon-2 width=320 every 60hz").unwrap();
        match keyed {
            S2Command::Watch(spec) => {
                assert_eq!(spec.interval, Duration::from_micros(16_667));
                let disp = spec.display.expect("display target");
                assert_eq!(disp.monitor_key.as_deref(), Some("mon-2"));
                assert!(!disp.is_preview);
                assert_eq!(disp.policy_namespace(), "system.display.capture/mon-2");
            }
            other => panic!("expected Watch command, got {other:?}"),
        }
    }
}
