use crate::adapter::S2Error;
use crate::watch::{
    DisplayWatchTarget, SpectrumWatchTarget, WatchSpec, default_display_watch_interval,
    default_spectrum_interval, default_watch_interval, serde_domain,
};
use linqr::entity::{ColType, ColumnDef, Queryable, Schema};
use linqr_wire::{WireFilter, WireOp, WireQuery, WireSort, WireSortDir, WireTerminal};
use s2_spec::{
    AudioChannelLayout, AudioDeviceRecord, AudioDirection, AudioSpectrumFrame, CanonicalDomain,
    ClipboardMimeEntry, DeviceExport, DeviceRecord, DisplayCaptureOptions, DisplayColorMode,
    DisplayMonitorRecord, DisplayPreviewFrame, MachineCard, MemoryPool, MetricSample,
    NamespaceCapabilityRow, NamespacePath, ProcessRecord, ServiceDependency, ServiceRecord,
    ServiceVerb, SocketBinding, SpectrumOptions, StorageVolume, is_namespace_moniker,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchMode {
    Sequential,
    Concurrent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HavingClause {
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

/// Parses a human-friendly duration literal (`500ms`, `2s`, `5s`, `1m`, `1h`).
pub fn parse_duration(raw: &str) -> Result<Duration, S2Error> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err(S2Error::Parse {
            message: "empty duration value".into(),
            hint: "Use durations like `500ms`, `2s`, `5s`, or `1m`.".into(),
        });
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
            hint: "Specify a unit suffix: `ms`, `s`, `m`, or `h` (e.g. `500ms`, `5s`, `1m`).".into(),
        });
    };

    let amount: f64 = num_str.trim().parse().map_err(|_| S2Error::Parse {
        message: format!("invalid numeric duration `{raw}`"),
        hint: "Use positive durations like `500ms`, `2s`, `5s`, or `1m`.".into(),
    })?;
    if !amount.is_finite() || amount <= 0.0 {
        return Err(S2Error::Parse {
            message: format!("duration `{raw}` must be strictly positive"),
            hint: "Use positive durations like `500ms`, `2s`, `5s`, or `1m`.".into(),
        });
    }
    let ms = (amount * multiplier_ms).round();
    if !ms.is_finite() || ms < 1.0 || ms > (u64::MAX as f64) {
        return Err(S2Error::Parse {
            message: format!("duration `{raw}` is out of supported range"),
            hint: "Use positive durations like `500ms`, `2s`, `5s`, or `1m`.".into(),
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
            hint: "Use `[having <subcol>] [where <expr>] [orderby <field> [asc|desc]] [take <n>] [select <f1,f2>]`."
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
    // containing the words "then" or "also" are never split as batch combinators.
    if let Some(ask_cmd) = try_parse_ask(tokens) {
        return Ok(ask_cmd);
    }

    // Split on top-level `then` (Sequential) first, then `also` (Concurrent) within each clause.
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

    // Help after `this`
    if matches!(head.as_str(), "help" | "--help" | "-h") {
        return Ok(S2Command::Help);
    }

    // Gear-2 Fleet fan-out: `lan/<host_or_all> <rest...>`
    if head.starts_with("lan/") {
        let target_host = slice[0][4..].trim().to_owned();
        if target_host.is_empty() {
            return Err(S2Error::Parse {
                message: "`lan/<target>` requires a peer host name or `all`".into(),
                hint: "Try `s2 lan/all doctor` or `s2 lan/test-01 storage`.".into(),
            });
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

    // Host state baseline snapshot: `[this] snapshot [path]`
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

    // Host state drift diff: `[this] diff <path>`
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

    // Cold discovery: `describe [domain|namespace]`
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

    // Tier-0 Capability Namespace Verbs: `get <ns> ...`, `set <ns> ...`, `run <ns> ...`
    if head == "get" {
        return parse_namespace_get(tail);
    }
    if head == "set" {
        return parse_namespace_set(tail);
    }
    if head == "run" {
        return parse_namespace_run(tail);
    }

    // Cold intent resolution: `ask ...`
    if head == "ask" {
        return Ok(S2Command::Ask(tail.join(" ").trim().to_owned()));
    }

    // Full-stack horizontal (Koi) + vertical (S²) trace: `[this] explain <service-or-route>`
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

    // Reactive watch: `[this] watch <domain|audio.spectrum> ...`
    if head == "watch" {
        let Some(dom_tok) = tail.first() else {
            return Err(S2Error::Parse {
                message: "`watch` requires a target domain or stream namespace".into(),
                hint: "Try `s2 watch services take 5 within 10s` or `s2 watch audio.spectrum bins=24 layout=mono`.".into(),
            });
        };
        if looks_like_namespace_token(dom_tok) {
            let ns_path = parse_namespace_path(dom_tok)?;
            if let Some((device_key, direction)) = resolve_spectrum_watch_target(&ns_path)? {
                return parse_spectrum_watch_clauses(device_key, direction, &tail[1..])
                    .map(S2Command::Watch);
            }
            if let Some((monitor_key, is_preview)) = resolve_display_watch_target(&ns_path) {
                return parse_display_watch_clauses(monitor_key, is_preview, &tail[1..])
                    .map(S2Command::Watch);
            }
            return Err(S2Error::Query {
                domain: ns_path.canonical.clone(),
                message: format!("namespace `{}` does not support `watch` streams", ns_path.canonical),
                hint: "Streamable namespaces: `audio.spectrum`, `audio.devices.playback/<id>.spectrum`, `audio.devices.recording/<id>.spectrum`, `display.screenshot`, `display.preview`, `display.monitors/<id>.screenshot`.".into(),
            });
        }
        let domain = CanonicalDomain::parse(dom_tok).ok_or_else(|| S2Error::UnknownDomain {
            requested: dom_tok.clone(),
        })?;
        let watch_tail = strip_lan_cards_subnoun(domain, &tail[1..]);
        return parse_watch_clauses(domain, watch_tail).map(S2Command::Watch);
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
        }
        return parse_namespace_get_tail(path, tail);
    }

    // Resolve domain
    let domain = CanonicalDomain::parse(&head).ok_or_else(|| S2Error::UnknownDomain {
        requested: slice[0].clone(),
    })?;
    let effective_tail = strip_lan_cards_subnoun(domain, tail);

    // Suffix `<domain> describe`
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

fn parse_namespace_path(raw: &str) -> Result<NamespacePath, S2Error> {
    NamespacePath::parse(raw).map_err(|message| S2Error::Parse {
        message,
        hint: "Use canonical `system.*` paths or Tier-0 monikers (audio, appearance, clock/time, clipboard/clip, power, display, network/net, notify).".into(),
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
    // Display screenshot/preview reads accept optional `width=N` and `mode=rgb|gray`.
    if let Some((_, is_preview)) = resolve_display_watch_target(&path) {
        let mut opts = if is_preview {
            DisplayCaptureOptions::preview()
        } else {
            DisplayCaptureOptions::default()
        };
        let mut details = false;
        let mut idx = 0usize;
        let mut set_width = false;
        let mut set_mode = false;

        while idx < tail.len() {
            let tok = &tail[idx];
            let low = tok.to_ascii_lowercase();
            if matches!(low.as_str(), "details" | "--details") {
                details = true;
                idx += 1;
            } else if let Some(val) = low
                .strip_prefix("width=")
                .or_else(|| low.strip_prefix("--width="))
            {
                opts.width = Some(parse_display_width_value(val)?);
                set_width = true;
                idx += 1;
            } else if let Some(val) = low
                .strip_prefix("mode=")
                .or_else(|| low.strip_prefix("--mode="))
            {
                opts.mode = parse_display_mode_value(val)?;
                set_mode = true;
                idx += 1;
            } else if matches!(low.as_str(), "width" | "--width") {
                idx += 1;
                let raw = tail.get(idx).ok_or_else(|| S2Error::Parse {
                    message: "`width` requires a pixel value between 32 and 3840".into(),
                    hint: "Example: `width=320` or `width 640`.".into(),
                })?;
                opts.width = Some(parse_display_width_value(raw)?);
                set_width = true;
                idx += 1;
            } else if matches!(low.as_str(), "mode" | "--mode") {
                idx += 1;
                let raw = tail.get(idx).ok_or_else(|| S2Error::Parse {
                    message: "`mode` requires `rgb` or `gray`".into(),
                    hint: "Example: `mode=gray` or `mode rgb`.".into(),
                })?;
                opts.mode = parse_display_mode_value(raw)?;
                set_mode = true;
                idx += 1;
            } else if !is_preview && !set_width && tok.chars().all(|c| c.is_ascii_digit()) {
                opts.width = Some(parse_display_width_value(tok)?);
                set_width = true;
                idx += 1;
            } else if !set_mode && DisplayColorMode::parse_str(tok).is_ok() {
                opts.mode = parse_display_mode_value(tok)?;
                set_mode = true;
                idx += 1;
            } else {
                return Err(S2Error::Parse {
                    message: format!("unexpected token `{tok}` for `get {}`", path.canonical),
                    hint: "Supported options: `[width=32..=3840] [mode=rgb|gray]`.".into(),
                });
            }
        }

        return Ok(S2Command::NamespaceGet {
            path,
            mime_hint: None,
            query: None,
            details,
            capture_opts: Some(opts),
        });
    }

    if tail.is_empty() {
        return Ok(S2Command::NamespaceGet {
            path,
            mime_hint: None,
            query: None,
            details: false,
            capture_opts: None,
        });
    }

    // Typed namespace collections support full Shell-Native LINQ clauses.
    if path.item_key.is_none()
        && let Some(schema) = namespace_collection_schema(&path.canonical)
    {
        let (wire_query, details) = parse_schema_query_clauses(schema, &path.canonical, tail)?;
        return Ok(S2Command::NamespaceGet {
            path,
            mime_hint: None,
            query: Some(wire_query),
            details,
            capture_opts: None,
        });
    }

    // Scalar/subtree/blob namespace reads accept optional `details` and/or a MIME hint.
    let mut details = false;
    let mut mime_hint: Option<String> = None;
    let mut idx = 0usize;

    while idx < tail.len() {
        let tok = &tail[idx];
        let low = tok.to_ascii_lowercase();
        if matches!(low.as_str(), "details" | "--details") {
            details = true;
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
    schema: &'static Schema,
    label: &str,
    tokens: &[String],
) -> Result<(WireQuery, bool), S2Error> {
    let mut details = false;
    let mut filters: Vec<WireFilter> = Vec::new();
    let mut order_by: Vec<WireSort> = Vec::new();
    let mut select: Option<Vec<String>> = None;
    let mut skip: Option<usize> = None;
    let mut take: Option<usize> = None;
    let mut terminal: Option<WireTerminal> = None;

    let mut idx = 0usize;
    while idx < tokens.len() {
        let kw = tokens[idx].to_ascii_lowercase();
        match kw.as_str() {
            "details" | "--details" => {
                details = true;
                idx += 1;
            }
            "where" => {
                idx += 1;
                let (f, next_idx) = parse_where_clause(tokens, idx, schema, label)?;
                filters.push(f);
                idx = next_idx;
            }
            "orderby" | "order_by" | "sortby" | "sort_by" => {
                idx += 1;
                let (sorts, next_idx) = parse_orderby_clause(tokens, idx, schema, label)?;
                order_by.extend(sorts);
                idx = next_idx;
            }
            "skip" | "offset" => {
                idx += 1;
                let n = parse_usize_arg(tokens, idx, &kw)?;
                skip = Some(n);
                idx += 1;
            }
            "take" | "limit" | "top" => {
                idx += 1;
                let n = parse_usize_arg(tokens, idx, &kw)?;
                take = Some(n);
                idx += 1;
            }
            "select" | "fields" => {
                idx += 1;
                let (fields, next_idx) = parse_select_fields(tokens, idx, schema, label)?;
                select = Some(fields);
                idx = next_idx;
            }
            "count" => {
                terminal = Some(WireTerminal::Count);
                idx += 1;
            }
            "exists" => {
                terminal = Some(WireTerminal::Exists);
                idx += 1;
            }
            other => {
                return Err(S2Error::Parse {
                    message: format!("unexpected token `{other}` in `{label}` query"),
                    hint: format!(
                        "Supported clauses: `[where <expr>] [orderby <field> [asc|desc]] [skip <n>] [take <n>] [select <f1,f2>] [count|exists]` (fields: {}).",
                        valid_fields_hint(schema)
                    ),
                });
            }
        }
    }

    Ok((
        WireQuery {
            filter: combine_and(filters),
            order_by,
            select,
            skip,
            take,
            terminal,
            ..WireQuery::default()
        },
        details,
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
            if tok.contains(char::is_whitespace) || tok.is_empty() {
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
    if tail.is_empty() {
        return Ok(None);
    }
    // Never treat query clauses as a service verb action.
    if is_query_clause_keyword(&tail[0]) {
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

    // Check if any positional token is a service verb (`start` | `stop` | `restart` | `enable` | `disable`)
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

fn parse_spectrum_select_fields(
    tokens: &[String],
    mut idx: usize,
    schema: &'static Schema,
    domain: &str,
) -> Result<(Vec<String>, usize), S2Error> {
    let mut fields = Vec::new();
    while idx < tokens.len() {
        let tok = &tokens[idx];
        let low = tok.to_ascii_lowercase();
        if is_query_clause_keyword(tok)
            || low.starts_with("bins=")
            || low.starts_with("--bins=")
            || low.starts_with("layout=")
            || low.starts_with("--layout=")
            || matches!(low.as_str(), "--bins" | "--layout")
        {
            break;
        }
        for part in tok.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let canonical = if trimmed.eq_ignore_ascii_case("bands") {
                "bands".to_owned()
            } else if trimmed.eq_ignore_ascii_case("channels") {
                "channels".to_owned()
            } else {
                resolve_schema_column(schema, domain, trimmed)?.0
            };
            if !fields.contains(&canonical) {
                fields.push(canonical);
            }
        }
        idx += 1;
    }

    if fields.is_empty() {
        return Err(S2Error::Query {
            domain: domain.to_owned(),
            message: "`select` requires at least one field name".into(),
            hint: format!(
                "Valid fields for `{domain}`: bands, channels, {}",
                valid_fields_hint(schema)
            ),
        });
    }
    Ok((fields, idx))
}

fn parse_spectrum_watch_clauses(
    device_key: Option<String>,
    direction: AudioDirection,
    tokens: &[String],
) -> Result<WatchSpec, S2Error> {
    let schema = AudioSpectrumFrame::schema();
    let domain_label = "system.audio.spectrum";
    let mut options = SpectrumOptions::default();
    let mut wire_query = WireQuery::default();
    let mut take: Option<usize> = None;
    let mut within: Option<Duration> = None;
    let mut interval = default_spectrum_interval();
    let mut no_initial = false;
    let mut filters: Vec<WireFilter> = Vec::new();

    let mut idx = 0usize;
    while idx < tokens.len() {
        let tok = &tokens[idx];
        let low = tok.to_ascii_lowercase();

        if let Some(val) = low
            .strip_prefix("bins=")
            .or_else(|| low.strip_prefix("--bins="))
        {
            options.bins = parse_spectrum_bins_value(val)?;
            idx += 1;
            continue;
        }
        if let Some(val) = low
            .strip_prefix("layout=")
            .or_else(|| low.strip_prefix("--layout="))
        {
            options.layout = parse_spectrum_layout_value(val)?;
            idx += 1;
            continue;
        }

        match low.as_str() {
            "bins" | "--bins" => {
                idx += 1;
                let raw = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                    message: "`bins` requires a value (3, 8, 16, 24, or 32)".into(),
                    hint: "Example: `bins=24` or `bins 16`.".into(),
                })?;
                options.bins = parse_spectrum_bins_value(raw)?;
                idx += 1;
            }
            "layout" | "--layout" => {
                idx += 1;
                let raw = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                    message: "`layout` requires a value (mono, stereo, quad, 5.1, 7.1, native)".into(),
                    hint: "Example: `layout=stereo` or `layout 5.1`.".into(),
                })?;
                options.layout = parse_spectrum_layout_value(raw)?;
                idx += 1;
            }
            "where" => {
                idx += 1;
                let (filter, next_idx) = parse_where_clause(tokens, idx, schema, domain_label)?;
                filters.push(filter);
                idx = next_idx;
            }
            "select" | "fields" => {
                idx += 1;
                let (fields, next_idx) =
                    parse_spectrum_select_fields(tokens, idx, schema, domain_label)?;
                wire_query.select = Some(fields);
                idx = next_idx;
            }
            "take" | "limit" | "top" => {
                idx += 1;
                let n = parse_usize_arg(tokens, idx, &low)?;
                take = Some(n);
                idx += 1;
            }
            "within" | "timeout" | "for" => {
                idx += 1;
                let raw = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                    message: format!("`{low}` requires a duration argument"),
                    hint: "Example: `within 5s` or `within 500ms`.".into(),
                })?;
                within = Some(parse_duration(raw)?);
                idx += 1;
            }
            "every" | "interval" => {
                idx += 1;
                let raw = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                    message: format!("`{low}` requires a duration argument"),
                    hint: "Example: `every 33ms` or `every 50ms`.".into(),
                })?;
                interval = parse_duration(raw)?;
                idx += 1;
            }
            "--no-initial" | "no-initial" | "no_initial" | "--changes-only" | "changes-only"
            | "changes_only" => {
                no_initial = true;
                idx += 1;
            }
            other => {
                return Err(S2Error::Parse {
                    message: format!("unexpected token `{other}` in `watch audio.spectrum`"),
                    hint: "Supported clauses: `[bins=3|8|16|24|32] [layout=mono|stereo|quad|5.1|7.1|native] [where <expr>] [select <f1,f2>] [every <dur>] [take <n>] [within <dur>]`.".into(),
                });
            }
        }
    }

    wire_query.filter = combine_and(filters);
    Ok(WatchSpec {
        domain: CanonicalDomain::Capabilities,
        point_key: None,
        wire_query,
        take,
        within,
        interval,
        no_initial,
        spectrum: Some(SpectrumWatchTarget {
            device_key,
            direction,
            options,
        }),
        display: None,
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
            hint: "Use `display.screenshot`, `display.preview`, `display.monitors/<id>.screenshot`, or `display.monitors/<id>.preview`.".into(),
        });
    };
    let tokens = tokenize_command_str(query_str)?;
    parse_display_watch_clauses(monitor_key, is_preview, &tokens)
}

fn resolve_display_watch_target(path: &NamespacePath) -> Option<(Option<String>, bool)> {
    if path.item_key.is_none() {
        return match path.canonical.as_str() {
            "system.display.screenshot" => Some((None, false)),
            "system.display.preview" => Some((None, true)),
            _ => None,
        };
    }
    if let (Some(col), Some(item_key), Some(member)) =
        (&path.collection, &path.item_key, &path.member)
        && col == "system.display.monitors"
    {
        return match member.as_str() {
            "screenshot" => Some((Some(item_key.clone()), false)),
            "preview" => Some((Some(item_key.clone()), true)),
            _ => None,
        };
    }
    None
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

fn parse_display_select_fields(
    tokens: &[String],
    mut idx: usize,
    schema: &'static Schema,
    domain: &str,
) -> Result<(Vec<String>, usize), S2Error> {
    let mut fields = Vec::new();
    while idx < tokens.len() {
        let tok = &tokens[idx];
        let low = tok.to_ascii_lowercase();
        if is_query_clause_keyword(tok)
            || low.starts_with("width=")
            || low.starts_with("--width=")
            || low.starts_with("mode=")
            || low.starts_with("--mode=")
            || matches!(low.as_str(), "width" | "--width" | "mode" | "--mode")
        {
            break;
        }
        for part in tok.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let canonical = if trimmed.eq_ignore_ascii_case("data_b64") {
                "data_b64".to_owned()
            } else {
                resolve_schema_column(schema, domain, trimmed)?.0
            };
            if !fields.contains(&canonical) {
                fields.push(canonical);
            }
        }
        idx += 1;
    }

    if fields.is_empty() {
        return Err(S2Error::Query {
            domain: domain.to_owned(),
            message: "`select` requires at least one field name".into(),
            hint: format!(
                "Valid fields for `{domain}`: data_b64, {}",
                valid_fields_hint(schema)
            ),
        });
    }
    Ok((fields, idx))
}

fn parse_display_watch_clauses(
    monitor_key: Option<String>,
    is_preview: bool,
    tokens: &[String],
) -> Result<WatchSpec, S2Error> {
    let schema = DisplayPreviewFrame::schema();
    let domain_label = "system.display.screenshot";
    let mut options = if is_preview {
        DisplayCaptureOptions::preview()
    } else {
        DisplayCaptureOptions::stream_default()
    };
    let mut wire_query = WireQuery::default();
    let mut take: Option<usize> = None;
    let mut within: Option<Duration> = None;
    let mut interval = default_display_watch_interval();
    let mut no_initial = false;
    let mut filters: Vec<WireFilter> = Vec::new();

    let mut idx = 0usize;
    while idx < tokens.len() {
        let tok = &tokens[idx];
        let low = tok.to_ascii_lowercase();

        if let Some(val) = low
            .strip_prefix("width=")
            .or_else(|| low.strip_prefix("--width="))
        {
            options.width = Some(parse_display_width_value(val)?);
            idx += 1;
            continue;
        }
        if let Some(val) = low
            .strip_prefix("mode=")
            .or_else(|| low.strip_prefix("--mode="))
        {
            options.mode = parse_display_mode_value(val)?;
            idx += 1;
            continue;
        }

        match low.as_str() {
            "width" | "--width" => {
                idx += 1;
                let raw = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                    message: "`width` requires a pixel value (32..=3840)".into(),
                    hint: "Example: `width=256` or `width 128`.".into(),
                })?;
                options.width = Some(parse_display_width_value(raw)?);
                idx += 1;
            }
            "mode" | "--mode" => {
                idx += 1;
                let raw = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                    message: "`mode` requires a value (`rgb` or `gray`)".into(),
                    hint: "Example: `mode=gray` or `mode rgb`.".into(),
                })?;
                options.mode = parse_display_mode_value(raw)?;
                idx += 1;
            }
            "where" => {
                idx += 1;
                let (filter, next_idx) = parse_where_clause(tokens, idx, schema, domain_label)?;
                filters.push(filter);
                idx = next_idx;
            }
            "select" | "fields" => {
                idx += 1;
                let (fields, next_idx) =
                    parse_display_select_fields(tokens, idx, schema, domain_label)?;
                wire_query.select = Some(fields);
                idx = next_idx;
            }
            "take" | "limit" | "top" => {
                idx += 1;
                let n = parse_usize_arg(tokens, idx, &low)?;
                take = Some(n);
                idx += 1;
            }
            "within" | "timeout" | "for" => {
                idx += 1;
                let raw = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                    message: format!("`{low}` requires a duration argument"),
                    hint: "Example: `within 5s` or `within 500ms`.".into(),
                })?;
                within = Some(parse_duration(raw)?);
                idx += 1;
            }
            "every" | "interval" => {
                idx += 1;
                let raw = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                    message: format!("`{low}` requires a duration argument"),
                    hint: "Example: `every 500ms` or `every 1s`.".into(),
                })?;
                interval = parse_duration(raw)?;
                idx += 1;
            }
            "--no-initial" | "no-initial" | "no_initial" | "--changes-only" | "changes-only"
            | "changes_only" => {
                no_initial = true;
                idx += 1;
            }
            other => {
                return Err(S2Error::Parse {
                    message: format!("unexpected token `{other}` in `watch display.screenshot`"),
                    hint: "Supported clauses: `[width=32..=3840] [mode=rgb|gray] [where <expr>] [select <f1,f2>] [every <dur>] [take <n>] [within <dur>]`.".into(),
                });
            }
        }
    }

    wire_query.filter = combine_and(filters);
    Ok(WatchSpec {
        domain: CanonicalDomain::Capabilities,
        point_key: None,
        wire_query,
        take,
        within,
        interval,
        no_initial,
        spectrum: None,
        display: Some(DisplayWatchTarget {
            monitor_key,
            is_preview,
            options,
        }),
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
    let domain_name = domain.name();

    let mut spec = WatchSpec {
        domain,
        point_key: None,
        wire_query: WireQuery::default(),
        take: None,
        within: None,
        interval: default_watch_interval(),
        no_initial: false,
        spectrum: None,
        display: None,
    };

    let mut idx = 0usize;
    if let Some(first) = tokens.get(idx)
        && !is_watch_clause_keyword(first)
    {
        spec.point_key = Some(first.clone());
        idx += 1;
    }

    let mut filters: Vec<WireFilter> = Vec::new();

    while idx < tokens.len() {
        let kw = tokens[idx].to_ascii_lowercase();
        match kw.as_str() {
            "where" => {
                idx += 1;
                let (filter, next_idx) = parse_where_clause(tokens, idx, schema, domain_name)?;
                filters.push(filter);
                idx = next_idx;
            }
            "select" | "fields" => {
                idx += 1;
                let (fields, next_idx) = parse_select_fields(tokens, idx, schema, domain_name)?;
                spec.wire_query.select = Some(fields);
                idx = next_idx;
            }
            "take" | "limit" | "top" => {
                idx += 1;
                let n = parse_usize_arg(tokens, idx, &kw)?;
                spec.take = Some(n);
                idx += 1;
            }
            "within" | "timeout" | "for" => {
                idx += 1;
                let raw = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                    message: format!("`{kw}` requires a duration argument"),
                    hint: "Example: `within 5s` or `within 500ms`.".into(),
                })?;
                spec.within = Some(parse_duration(raw)?);
                idx += 1;
            }
            "every" | "interval" => {
                idx += 1;
                let raw = tokens.get(idx).ok_or_else(|| S2Error::Parse {
                    message: format!("`{kw}` requires a duration argument"),
                    hint: "Example: `every 500ms` or `every 2s`.".into(),
                })?;
                spec.interval = parse_duration(raw)?;
                idx += 1;
            }
            "--no-initial" | "no-initial" | "no_initial" | "--changes-only" | "changes-only"
            | "changes_only" => {
                spec.no_initial = true;
                idx += 1;
            }
            other => {
                return Err(S2Error::Parse {
                    message: format!("unexpected token `{other}` in `watch {domain_name}`"),
                    hint: "Supported watch clauses: `[key] [where <expr>] [select <f1,f2>] [take <n>] [within <dur>] [every <dur>] [--changes-only|--no-initial]`."
                        .into(),
                });
            }
        }
    }

    spec.wire_query.filter = combine_and(filters);
    Ok(spec)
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
    let mut having: Option<HavingClause> = None;
    let mut filters: Vec<WireFilter> = Vec::new();
    let mut order_by: Vec<WireSort> = Vec::new();
    let mut select: Option<Vec<String>> = None;
    let mut skip: Option<usize> = None;
    let mut take: Option<usize> = None;
    let mut terminal: Option<WireTerminal> = None;

    let mut idx = 0usize;

    // Optional leading `[details]` and `[<point_key>]` in either order before clauses.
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

    while idx < tokens.len() {
        let kw = tokens[idx].to_ascii_lowercase();
        match kw.as_str() {
            "details" | "--details" => {
                details = true;
                idx += 1;
            }
            "having" => {
                idx += 1;
                let subcol = tokens.get(idx).ok_or_else(|| S2Error::Query {
                    domain: domain_name.to_owned(),
                    message: "`having` requires a sub-collection name".into(),
                    hint: match domain {
                        CanonicalDomain::Memory => "Use `having pools where ...`.".into(),
                        CanonicalDomain::Devices => "Use `having exports where ...`.".into(),
                        CanonicalDomain::Services => "Use `having dependencies where ...`.".into(),
                        _ => format!("Domain `{domain_name}` has no sub-collections."),
                    },
                })?;
                let sub_low = subcol.to_ascii_lowercase();
                idx += 1;

                match (domain, sub_low.as_str()) {
                    (CanonicalDomain::Memory, "pools") => {
                        // On `memory`, `having pools` scopes directly onto `MemoryPool`.
                        if tokens
                            .get(idx)
                            .is_some_and(|t| t.eq_ignore_ascii_case("where"))
                        {
                            idx += 1;
                            let (f, next_idx) =
                                parse_where_clause(tokens, idx, MemoryPool::schema(), "memory")?;
                            filters.push(f);
                            idx = next_idx;
                        }
                    }
                    (CanonicalDomain::Devices, "exports") => {
                        let mut sub_query = WireQuery::default();
                        if tokens
                            .get(idx)
                            .is_some_and(|t| t.eq_ignore_ascii_case("where"))
                        {
                            idx += 1;
                            let (f, next_idx) = parse_where_clause(
                                tokens,
                                idx,
                                DeviceExport::schema(),
                                "devices.exports",
                            )?;
                            sub_query.filter = Some(f);
                            idx = next_idx;
                        }
                        having = Some(HavingClause {
                            subcollection: "exports".into(),
                            wire_query: sub_query,
                        });
                    }
                    (CanonicalDomain::Services, "dependencies" | "deps") => {
                        let mut sub_query = WireQuery::default();
                        if tokens
                            .get(idx)
                            .is_some_and(|t| t.eq_ignore_ascii_case("where"))
                        {
                            idx += 1;
                            let (f, next_idx) = parse_where_clause(
                                tokens,
                                idx,
                                ServiceDependency::schema(),
                                "services.dependencies",
                            )?;
                            sub_query.filter = Some(f);
                            idx = next_idx;
                        }
                        having = Some(HavingClause {
                            subcollection: "dependencies".into(),
                            wire_query: sub_query,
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
                            hint: "Valid sub-collections for `services`: dependencies.".into(),
                        });
                    }
                    (_, other) => {
                        return Err(S2Error::Query {
                            domain: domain_name.to_owned(),
                            message: format!(
                                "domain `{domain_name}` does not have sub-collection `{other}`"
                            ),
                            hint: "Only `memory` (`having pools`), `devices` (`having exports`), and `services` (`having dependencies`) support `having`."
                                .into(),
                        });
                    }
                }
            }
            "where" => {
                idx += 1;
                let (f, next_idx) = parse_where_clause(tokens, idx, schema, domain_name)?;
                filters.push(f);
                idx = next_idx;
            }
            "orderby" | "order_by" | "sortby" | "sort_by" => {
                idx += 1;
                let (sorts, next_idx) = parse_orderby_clause(tokens, idx, schema, domain_name)?;
                order_by.extend(sorts);
                idx = next_idx;
            }
            "skip" | "offset" => {
                idx += 1;
                let n = parse_usize_arg(tokens, idx, &kw)?;
                skip = Some(n);
                idx += 1;
            }
            "take" | "limit" | "top" => {
                idx += 1;
                let n = parse_usize_arg(tokens, idx, &kw)?;
                take = Some(n);
                idx += 1;
            }
            "select" | "fields" => {
                idx += 1;
                let (fields, next_idx) = parse_select_fields(tokens, idx, schema, domain_name)?;
                select = Some(fields);
                idx = next_idx;
            }
            "count" => {
                terminal = Some(WireTerminal::Count);
                idx += 1;
            }
            "exists" => {
                terminal = Some(WireTerminal::Exists);
                idx += 1;
            }
            other => {
                return Err(S2Error::Parse {
                    message: format!("unexpected token `{other}` in `{domain_name}` query"),
                    hint: "Supported clauses: `[having <subcol>] [where <expr>] [orderby <field> [asc|desc]] [skip <n>] [take <n>] [select <f1,f2>] [count|exists]`."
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
        wire_query: WireQuery {
            filter: combine_and(filters),
            order_by,
            select,
            skip,
            take,
            terminal,
            ..WireQuery::default()
        },
    })
}

fn combine_and(mut filters: Vec<WireFilter>) -> Option<WireFilter> {
    match filters.len() {
        0 => None,
        1 => filters.pop(),
        _ => Some(WireFilter::And { and: filters }),
    }
}

fn is_query_clause_keyword(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "where"
            | "having"
            | "orderby"
            | "order_by"
            | "sortby"
            | "sort_by"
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
            | "within"
            | "every"
            | "interval"
            | "--no-initial"
            | "no-initial"
            | "no_initial"
            | "--changes-only"
            | "changes-only"
            | "changes_only"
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
            | "timeout"
            | "for"
            | "every"
            | "interval"
            | "--no-initial"
            | "no-initial"
            | "no_initial"
            | "--changes-only"
            | "changes-only"
            | "changes_only"
    )
}

fn parse_usize_arg(tokens: &[String], idx: usize, kw: &str) -> Result<usize, S2Error> {
    let raw = tokens.get(idx).ok_or_else(|| S2Error::Parse {
        message: format!("`{kw}` requires a non-negative integer argument"),
        hint: format!("Example: `{kw} 10`."),
    })?;
    raw.parse::<usize>().map_err(|_| S2Error::Parse {
        message: format!("invalid integer `{raw}` for `{kw}`"),
        hint: format!("Provide a non-negative integer after `{kw}` (e.g. `{kw} 10`)."),
    })
}

fn parse_orderby_clause(
    tokens: &[String],
    mut idx: usize,
    schema: &'static Schema,
    domain: &str,
) -> Result<(Vec<WireSort>, usize), S2Error> {
    let mut sorts = Vec::new();
    while idx < tokens.len() {
        if is_query_clause_keyword(&tokens[idx]) {
            break;
        }
        let raw_field = tokens[idx].trim_end_matches(',');
        if raw_field.is_empty() {
            idx += 1;
            continue;
        }
        let had_trailing_comma = tokens[idx].ends_with(',');
        let (canonical, _) = resolve_schema_column(schema, domain, raw_field)?;
        idx += 1;

        let mut dir = WireSortDir::Asc;
        let mut dir_had_comma = false;
        if !had_trailing_comma
            && let Some(next) = tokens.get(idx)
        {
            let clean = next.trim_end_matches(',').to_ascii_lowercase();
            match clean.as_str() {
                "asc" | "ascending" => {
                    dir = WireSortDir::Asc;
                    dir_had_comma = next.ends_with(',');
                    idx += 1;
                }
                "desc" | "descending" => {
                    dir = WireSortDir::Desc;
                    dir_had_comma = next.ends_with(',');
                    idx += 1;
                }
                _ => {}
            }
        }
        sorts.push(WireSort {
            field: canonical,
            dir,
        });

        if !had_trailing_comma && !dir_had_comma {
            break;
        }
    }

    if sorts.is_empty() {
        return Err(S2Error::Query {
            domain: domain.to_owned(),
            message: "`orderby` requires at least one field name".into(),
            hint: format!("Valid fields for `{domain}`: {}", valid_fields_hint(schema)),
        });
    }
    Ok((sorts, idx))
}

fn parse_select_fields(
    tokens: &[String],
    mut idx: usize,
    schema: &'static Schema,
    domain: &str,
) -> Result<(Vec<String>, usize), S2Error> {
    let mut fields = Vec::new();
    while idx < tokens.len() {
        let tok = &tokens[idx];
        if is_query_clause_keyword(tok) {
            break;
        }
        for part in tok.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (canonical, _) = resolve_schema_column(schema, domain, trimmed)?;
            if !fields.contains(&canonical) {
                fields.push(canonical);
            }
        }
        idx += 1;
    }

    if fields.is_empty() {
        return Err(S2Error::Query {
            domain: domain.to_owned(),
            message: "`select` requires at least one field name".into(),
            hint: format!("Valid fields for `{domain}`: {}", valid_fields_hint(schema)),
        });
    }
    Ok((fields, idx))
}

// ============================================================================
// Schema Resolution & Literal Coercion
// ============================================================================

/// Resolves a user field name against `schema`:
/// 1. `pid` -> `id` on `processes`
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

    let candidate = if domain == "processes" && trimmed.eq_ignore_ascii_case("pid") {
        "id"
    } else if domain == "services.dependencies" && trimmed.eq_ignore_ascii_case("target") {
        "target_id"
    } else if domain == "services.dependencies" && trimmed.eq_ignore_ascii_case("service") {
        "service_id"
    } else {
        trimmed
    };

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

fn coerce_literal(
    domain: &str,
    field: &str,
    col: &ColumnDef,
    raw: &str,
) -> Result<Value, S2Error> {
    if raw.eq_ignore_ascii_case("null") {
        if col.nullable {
            return Ok(Value::Null);
        }
        return Err(S2Error::Query {
            domain: domain.to_owned(),
            message: format!("field `{field}` is not nullable"),
            hint: "Provide a non-null comparison value.".into(),
        });
    }

    match col.ty {
        ColType::U64 => raw.parse::<u64>().map(Value::from).map_err(|_| S2Error::Query {
            domain: domain.to_owned(),
            message: format!("invalid unsigned integer `{raw}` for `{field}`"),
            hint: format!("Provide a non-negative integer for `{field}` (e.g. `4096`)."),
        }),
        ColType::I64 => raw.parse::<i64>().map(Value::from).map_err(|_| S2Error::Query {
            domain: domain.to_owned(),
            message: format!("invalid integer `{raw}` for `{field}`"),
            hint: format!("Provide an integer value for `{field}`."),
        }),
        ColType::F64 => {
            let parsed: f64 = raw.parse().map_err(|_| S2Error::Query {
                domain: domain.to_owned(),
                message: format!("invalid number `{raw}` for `{field}`"),
                hint: format!("Provide a finite number for `{field}` (e.g. `0.85`)."),
            })?;
            serde_json::Number::from_f64(parsed)
                .map(Value::Number)
                .ok_or_else(|| S2Error::Query {
                    domain: domain.to_owned(),
                    message: format!("non-finite number `{raw}` for `{field}`"),
                    hint: format!("Provide a finite number for `{field}`."),
                })
        }
        ColType::Bool => match raw.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Ok(Value::Bool(true)),
            "false" | "0" | "no" => Ok(Value::Bool(false)),
            _ => Err(S2Error::Query {
                domain: domain.to_owned(),
                message: format!("invalid boolean `{raw}` for `{field}`"),
                hint: "Use `true` or `false` (or bare field name for `true`).".into(),
            }),
        },
        ColType::Sym => {
            let norm = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
            let variants = col.variants.unwrap_or(&[]);
            if let Some(&matched) = variants.iter().find(|&&v| v.eq_ignore_ascii_case(&norm)) {
                Ok(Value::String(matched.to_owned()))
            } else {
                Err(S2Error::Query {
                    domain: domain.to_owned(),
                    message: format!("invalid value `{raw}` for enum field `{field}`"),
                    hint: format!("valid values for `{field}`: {}", variants.join(" | ")),
                })
            }
        }
        _ => Ok(Value::String(raw.to_owned())),
    }
}

// ============================================================================
// Recursive-Descent `where` Expression Parser (or < and < not + parens)
// ============================================================================

#[derive(Clone, Copy, Debug)]
enum WordOp {
    Binary(WireOp),
    Unary(WireOp),
    InList,
}

fn parse_word_op(tok: &str) -> Option<WordOp> {
    match tok.to_ascii_lowercase().as_str() {
        "=" | "==" | "eq" | "-eq" | "is" => Some(WordOp::Binary(WireOp::Eq)),
        "!=" | "ne" | "-ne" | "isnot" => Some(WordOp::Binary(WireOp::Ne)),
        ">" | "gt" | "-gt" => Some(WordOp::Binary(WireOp::Gt)),
        ">=" | "ge" | "gte" | "-ge" => Some(WordOp::Binary(WireOp::Ge)),
        "<" | "lt" | "-lt" => Some(WordOp::Binary(WireOp::Lt)),
        "<=" | "le" | "lte" | "-le" => Some(WordOp::Binary(WireOp::Le)),
        "contains" | "has" | "like" | "icontains" => Some(WordOp::Binary(WireOp::Icontains)),
        "startswith" | "starts_with" | "istartswith" | "istarts_with" => {
            Some(WordOp::Binary(WireOp::IstartsWith))
        }
        "endswith" | "ends_with" | "iendswith" | "iends_with" => {
            Some(WordOp::Binary(WireOp::IendsWith))
        }
        "ieq" => Some(WordOp::Binary(WireOp::Ieq)),
        "in" => Some(WordOp::InList),
        "isnull" | "is_null" => Some(WordOp::Unary(WireOp::IsNull)),
        "isnotnull" | "is_not_null" => Some(WordOp::Unary(WireOp::IsNotNull)),
        _ => None,
    }
}

/// Finds the leftmost inline comparison operator (`==`, `!=`, `>=`, `<=`, `=`, `>`, `<`)
/// inside a single token like `port.connector=usb-c` or `available_mb>=6144`.
fn split_inline_op(tok: &str) -> Option<(&str, WireOp, &str)> {
    let bytes = tok.as_bytes();
    for i in 0..bytes.len() {
        let two = bytes.get(i..i + 2);
        let (op, len) = match two {
            Some(b"==") => (WireOp::Eq, 2),
            Some(b"!=") => (WireOp::Ne, 2),
            Some(b">=") => (WireOp::Ge, 2),
            Some(b"<=") => (WireOp::Le, 2),
            _ => match bytes[i] {
                b'=' => (WireOp::Eq, 1),
                b'>' => (WireOp::Gt, 1),
                b'<' => (WireOp::Lt, 1),
                _ => continue,
            },
        };
        let lhs = &tok[..i];
        let rhs = &tok[i + len..];
        if !lhs.is_empty() {
            return Some((lhs, op, rhs));
        }
    }
    None
}

struct WhereParser<'a> {
    tokens: Vec<String>,
    pos: usize,
    paren_depth: usize,
    schema: &'static Schema,
    domain: &'a str,
}

fn parse_where_clause(
    all_tokens: &[String],
    start: usize,
    schema: &'static Schema,
    domain: &str,
) -> Result<(WireFilter, usize), S2Error> {
    // Collect tokens belonging to this `where` clause up to the next top-level clause keyword.
    let mut end = start;
    let mut depth = 0usize;
    while end < all_tokens.len() {
        let tok = &all_tokens[end];
        if tok == "(" {
            depth += 1;
        } else if tok == ")" {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && is_query_clause_keyword(tok) {
            break;
        }
        end += 1;
    }

    if end == start {
        return Err(S2Error::Query {
            domain: domain.to_owned(),
            message: "`where` requires a filter predicate".into(),
            hint: format!("Valid fields for `{domain}`: {}", valid_fields_hint(schema)),
        });
    }

    // Expand quoted sub-expressions like `"(status=up or status=down)"` and outer parens.
    let mut expanded = Vec::with_capacity(end - start);
    for raw in &all_tokens[start..end] {
        if (raw.starts_with('(') || raw.ends_with(')'))
            && raw.contains(char::is_whitespace)
            && !raw.contains('\\')
            && let Ok(sub) = tokenize_command_str(raw)
        {
            expanded.extend(sub);
            continue;
        }
        expanded.push(raw.clone());
    }

    let mut parser = WhereParser {
        tokens: expanded,
        pos: 0,
        paren_depth: 0,
        schema,
        domain,
    };

    let filter = parser.parse_or()?;
    if parser.pos < parser.tokens.len() {
        return Err(S2Error::Query {
            domain: domain.to_owned(),
            message: format!("unexpected token `{}` in `where` clause", parser.tokens[parser.pos]),
            hint: "Combine predicates with `and` or `or` (e.g. `where status=up and autostart`)."
                .into(),
        });
    }
    Ok((filter, end))
}

impl<'a> WhereParser<'a> {
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.pos).map(String::as_str)
    }

    fn next(&mut self) -> Option<String> {
        if self.pos < self.tokens.len() {
            let tok = self.tokens[self.pos].clone();
            self.pos += 1;
            Some(tok)
        } else {
            None
        }
    }

    /// If the current token starts with `(` (e.g. `"(status=up"`), split out the leading `(`.
    fn peel_leading_open_paren(&mut self) -> bool {
        let Some(tok) = self.tokens.get(self.pos) else {
            return false;
        };
        if tok == "(" {
            self.pos += 1;
            return true;
        }
        if let Some(rest) = tok.strip_prefix('(')
            && !rest.is_empty()
        {
            self.tokens[self.pos] = rest.to_owned();
            return true;
        }
        false
    }

    /// Strips unmatched trailing `)` characters from a value/field token when inside open parens,
    /// inserting synthetic `)` tokens right after `self.pos`.
    fn peel_trailing_close_parens(&mut self, mut tok: String) -> String {
        if self.paren_depth == 0 {
            return tok;
        }
        let mut extra_closes = 0usize;
        while extra_closes < self.paren_depth && tok.ends_with(')') && tok.len() > 1 {
            // Only peel if this ')' is unmatched within `tok` itself.
            let opens = tok.chars().filter(|&c| c == '(').count();
            let closes = tok.chars().filter(|&c| c == ')').count();
            if closes > opens {
                tok.pop();
                extra_closes += 1;
            } else {
                break;
            }
        }
        for _ in 0..extra_closes {
            self.tokens.insert(self.pos, ")".to_owned());
        }
        tok
    }

    fn parse_or(&mut self) -> Result<WireFilter, S2Error> {
        let mut items = vec![self.parse_and()?];
        while self
            .peek()
            .is_some_and(|t| t.eq_ignore_ascii_case("or") || t == "||")
        {
            self.pos += 1;
            items.push(self.parse_and()?);
        }
        if items.len() == 1 {
            Ok(items.pop().unwrap())
        } else {
            Ok(WireFilter::Or { or: items })
        }
    }

    fn parse_and(&mut self) -> Result<WireFilter, S2Error> {
        let mut items = vec![self.parse_not()?];
        while self
            .peek()
            .is_some_and(|t| t.eq_ignore_ascii_case("and") || t == "&&")
        {
            self.pos += 1;
            items.push(self.parse_not()?);
        }
        if items.len() == 1 {
            Ok(items.pop().unwrap())
        } else {
            Ok(WireFilter::And { and: items })
        }
    }

    fn parse_not(&mut self) -> Result<WireFilter, S2Error> {
        if self
            .peek()
            .is_some_and(|t| t.eq_ignore_ascii_case("not") || t == "!")
        {
            self.pos += 1;
            let inner = self.parse_not()?;
            return Ok(WireFilter::Not {
                not: Box::new(inner),
            });
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<WireFilter, S2Error> {
        if self.peel_leading_open_paren() {
            self.paren_depth += 1;
            let inner = self.parse_or()?;
            if self.peek() == Some(")") {
                self.pos += 1;
                self.paren_depth -= 1;
                return Ok(inner);
            }
            return Err(S2Error::Query {
                domain: self.domain.to_owned(),
                message: "unclosed `(` in `where` expression".into(),
                hint: "Add a matching `)` to close the parenthesized predicate.".into(),
            });
        }

        let Some(raw_tok) = self.next() else {
            return Err(S2Error::Query {
                domain: self.domain.to_owned(),
                message: "unexpected end of `where` expression".into(),
                hint: format!(
                    "Expected a predicate on `{}` (fields: {}).",
                    self.domain,
                    valid_fields_hint(self.schema)
                ),
            });
        };

        // Case 1: Separated operator (`field <op> [value]`)
        if let Some(word_op) = self.peek().and_then(parse_word_op) {
            self.pos += 1; // consume operator
            return self.build_word_predicate(&raw_tok, word_op);
        }

        // Case 2: Inline symbolic operator (`field=val`, `field>=val`, `field!=val`, etc.)
        let tok = self.peel_trailing_close_parens(raw_tok);
        if let Some((lhs, op, rhs)) = split_inline_op(&tok) {
            let rhs_val = if rhs.is_empty() {
                let next_val = self.next().ok_or_else(|| S2Error::Query {
                    domain: self.domain.to_owned(),
                    message: format!("missing value after `{lhs}` operator"),
                    hint: "Provide a comparison value (e.g. `status=up`).".into(),
                })?;
                self.peel_trailing_close_parens(next_val)
            } else {
                rhs.to_owned()
            };
            return self.build_binary_predicate(lhs, op, &rhs_val);
        }

        // Case 3: Bare boolean field (`bus.bottlenecked`, `autostart`, `crashed`, etc.)
        let (canonical, col) = resolve_schema_column(self.schema, self.domain, &tok)?;
        if col.ty == ColType::Bool {
            return Ok(WireFilter::Predicate {
                field: canonical,
                op: WireOp::Eq,
                value: Some(Value::Bool(true)),
            });
        }

        Err(S2Error::Query {
            domain: self.domain.to_owned(),
            message: format!("field `{canonical}` is not boolean and requires an operator"),
            hint: format!("Example: `{canonical}=<value>` or `{canonical} eq <value>`."),
        })
    }

    fn build_word_predicate(&mut self, raw_field: &str, op: WordOp) -> Result<WireFilter, S2Error> {
        match op {
            WordOp::Unary(wire_op) => {
                let (canonical, _) = resolve_schema_column(self.schema, self.domain, raw_field)?;
                Ok(WireFilter::Predicate {
                    field: canonical,
                    op: wire_op,
                    value: None,
                })
            }
            WordOp::Binary(wire_op) => {
                let raw_val = self.next().ok_or_else(|| S2Error::Query {
                    domain: self.domain.to_owned(),
                    message: format!("missing value for `{raw_field}` predicate"),
                    hint: "Provide a value after the comparison operator.".into(),
                })?;
                let val = self.peel_trailing_close_parens(raw_val);
                self.build_binary_predicate(raw_field, wire_op, &val)
            }
            WordOp::InList => {
                let (canonical, col) = resolve_schema_column(self.schema, self.domain, raw_field)?;
                let mut combined = self.next().ok_or_else(|| S2Error::Query {
                    domain: self.domain.to_owned(),
                    message: format!("missing comma-separated list after `{canonical} in`"),
                    hint: format!("Example: `{canonical} in val1,val2`."),
                })?;
                combined = self.peel_trailing_close_parens(combined);
                while combined.ends_with(',') {
                    if let Some(next_part) = self.next() {
                        combined.push_str(&self.peel_trailing_close_parens(next_part));
                    } else {
                        break;
                    }
                }
                let trimmed = combined
                    .trim()
                    .trim_start_matches(['[', '('])
                    .trim_end_matches([']', ')']);
                let mut values = Vec::new();
                for item in trimmed.split(',') {
                    let s = item.trim();
                    if s.is_empty() {
                        continue;
                    }
                    values.push(coerce_literal(self.domain, &canonical, col, s)?);
                }
                if values.is_empty() {
                    return Err(S2Error::Query {
                        domain: self.domain.to_owned(),
                        message: format!("empty value list for `{canonical} in`"),
                        hint: format!("Example: `{canonical} in val1,val2`."),
                    });
                }
                Ok(WireFilter::Predicate {
                    field: canonical,
                    op: WireOp::In,
                    value: Some(Value::Array(values)),
                })
            }
        }
    }

    fn build_binary_predicate(
        &self,
        raw_field: &str,
        op: WireOp,
        raw_val: &str,
    ) -> Result<WireFilter, S2Error> {
        let (canonical, col) = resolve_schema_column(self.schema, self.domain, raw_field)?;

        // Normalize `ieq` on enum columns to `eq` after enum variant resolution.
        let effective_op = if op == WireOp::Ieq && col.ty == ColType::Sym {
            WireOp::Eq
        } else {
            op
        };

        // String pattern operators require a text column in LinqR Wire.
        if matches!(
            effective_op,
            WireOp::Contains
                | WireOp::StartsWith
                | WireOp::EndsWith
                | WireOp::Icontains
                | WireOp::IstartsWith
                | WireOp::IendsWith
                | WireOp::Ieq
        ) {
            if col.ty != ColType::Text {
                return Err(S2Error::Query {
                    domain: self.domain.to_owned(),
                    message: format!(
                        "text operator `{effective_op:?}` cannot be used on non-text field `{canonical}`"
                    ),
                    hint: "Use `=`, `eq`, `ne`, `in`, or ordering comparisons (`gt`, `ge`, `lt`, `le`)."
                        .into(),
                });
            }
            return Ok(WireFilter::Predicate {
                field: canonical,
                op: effective_op,
                value: Some(Value::String(raw_val.to_owned())),
            });
        }

        let coerced = coerce_literal(self.domain, &canonical, col, raw_val)?;
        Ok(WireFilter::Predicate {
            field: canonical,
            op: effective_op,
            value: Some(coerced),
        })
    }
}
