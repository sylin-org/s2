mod shell_sugar;
mod watch_parse;

use s2_spec::{Catalog, catalog::Shape};
pub use shell_sugar::resolve_schema_column;
use shell_sugar::{
    decode_with_s2_codec, is_query_clause_keyword, is_watch_clause_keyword, subcollection_schema,
};
pub use watch_parse::{
    is_file_image_token, parse_console_watch_query_str, parse_display_watch_query_str,
    parse_namespace_watch_query_str, parse_spectrum_watch_query_str, parse_watch_query_str,
};
use watch_parse::{
    parse_display_compression_value, parse_display_mode_value, parse_display_width_value,
    parse_watch_command, resolve_display_watch_target,
};

#[cfg(feature = "media")]
use crate::HardwareAccel;
use crate::S2Error;
use crate::codec::{DecodedQuery, S2OutputFormat, codec_err_to_s2, s2_codec};
#[cfg(feature = "media")]
use crate::pipeline::{
    PipelineSource, PipelineSpec, SignalSet, default_pipeline_audio_gain,
    default_pipeline_video_interval, validate_pipeline_slots,
};
use crate::watch::{
    ConsoleWatchTarget, DisplayWatchTarget, NamespaceWatchTarget, SpectrumWatchTarget, WatchSpec,
    default_console_watch_interval, default_display_watch_interval, default_spectrum_interval,
    default_system_events_interval, default_watch_interval, serde_domain,
};
use linqr::entity::{ColType, ColumnDef, Queryable, Schema};
use linqr_wire::WireQuery;
use s2_spec::{
    AudioChannelLayout, AudioDirection, AudioSpectrumFrame, DisplayCaptureOptions,
    DisplayColorMode, DisplayCompression, DisplayPreviewFrame, NamespacePath, ResourcePath,
    SetupCategory, SpectrumOptions, SystemEventRecord, WorkloadProfile, WorkloadSpec,
    parse_capacity_mb,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;
#[cfg(feature = "media")]
pub use watch_parse::parse_pipeline_query_str;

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
    pub domain: ResourcePath,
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
    DescribeDomain(#[serde(with = "serde_domain")] ResourcePath),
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

pub fn schema_for_domain(resource: ResourcePath) -> Option<&'static Schema> {
    Some(resource.node().schema?())
}

pub fn namespace_collection_schema(path: &str) -> Option<&'static Schema> {
    schema_for_domain(ResourcePath::resolve(path)?)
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
            hint:
                "Use durations or frequencies like `500ms`, `.5s`, `2s`, `15hz`, `30hz`, or `60hz`."
                    .into(),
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
                hint:
                    "Use durations or frequencies like `500ms`, `.5s`, `15hz`, `30hz`, or `60hz`."
                        .into(),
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
        hint:
            "Use positive durations or frequencies like `500ms`, `.5s`, `15hz`, `30hz`, or `60hz`."
                .into(),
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
    domain: ResourcePath,
    query_str: &str,
) -> Result<DomainQuery, S2Error> {
    parse_domain_query(domain, &tokenize_command_str(query_str)?)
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

    if let Some(target_host) = slice[0].strip_prefix("fleet/") {
        let target_host = target_host.trim().to_owned();
        if target_host.contains('/')
            || first_low == "this"
            || tail.first().is_some_and(|t| t.starts_with("fleet/"))
        {
            return Err(S2Error::Parse {
                message: "Expected a single fleet scope".into(),
                hint: "Try `fleet/all host`.".into(),
            });
        }
        if target_host.is_empty() {
            return Err(S2Error::Parse {
                message: "`fleet/<target>` requires a peer host name or `all`".into(),
                hint: "Try `s2 fleet/all doctor`, `s2 fleet/all package.updates`, `s2 fleet/all run update.apply --dry-run`, or `s2 fleet/test-popos get power`.".into(),
            });
        }
        if tail.first().is_some_and(|t| {
            t.eq_ignore_ascii_case("suitable") || t.eq_ignore_ascii_case("recommend")
        }) {
            return parse_workload_recommend(target_host, &tail[1..]);
        }
        let inner_cmd = if tail.is_empty() {
            "this".to_owned()
        } else {
            let inner = if matches!(
                tail[0].as_str(),
                "global" | "scope=global" | "per_host" | "scope=per_host"
            ) {
                &tail[1..]
            } else {
                tail
            };
            parse_single_clause(inner)?;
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
        if tail.len() != 1 {
            return Err(S2Error::Parse {
                message: "Expected one resource".into(),
                hint: "Try `describe service.inventory`.".into(),
            });
        }
        return describe_target(parse_namespace_path(&tail[0])?);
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

    let path = parse_namespace_path(&slice[0])?;
    if tail == ["describe"] {
        return describe_target(path);
    }
    if tail.first().is_some_and(|t| t == "watch") {
        let mut watch = vec![slice[0].clone()];
        watch.extend_from_slice(&tail[1..]);
        return parse_watch_command(&watch);
    }
    parse_namespace_get_tail(path, tail)
}

fn describe_target(path: NamespacePath) -> Result<S2Command, S2Error> {
    if path.item_key.is_none()
        && let Some(id) = ResourcePath::resolve(&path.canonical)
        && id.node().schema.is_some()
    {
        return Ok(S2Command::DescribeDomain(id));
    }
    Ok(S2Command::DescribeNamespace(path))
}

/// Parses a workload `max_age` value accepting either plain integer seconds (`60`, `300`)
/// or a human-friendly duration literal (`60s`, `5m`, `1h`).
pub fn parse_workload_max_age_secs(raw: &str) -> Result<u64, S2Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(S2Error::Parse {
            message: "empty `max_age` value".into(),
            hint:
                "Specify seconds or a duration like `max_age=60`, `max_age=60s`, or `max_age=5m`."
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
        b's' => (&value[..value.len() - 1], 1),
        b'm' => (&value[..value.len() - 1], 60),
        b'h' => (&value[..value.len() - 1], 3600),
        b'd' => (&value[..value.len() - 1], 86400),
        _ => (value.as_str(), 1),
    };
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds = digits.parse::<u64>().ok()?.checked_mul(scale)?;
    (seconds > 0 && seconds.checked_mul(1000).is_some()).then_some(seconds)
}

fn parse_workload_recommend(target_host: String, args: &[String]) -> Result<S2Command, S2Error> {
    const EXAMPLES_HINT: &str = "Examples: `s2 fleet/all suitable inference vram=12GiB ram=16GiB`, `s2 suitable encoding vram=4GiB`, `s2 fleet/all suitable build cores=8 ram=16GiB disk=20GiB`.";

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
                message: format!("expected `key=value` workload parameter, got `{tok}`"),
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

fn parse_namespace_path(raw: &str) -> Result<NamespacePath, S2Error> {
    NamespacePath::parse(raw).map_err(|message| S2Error::Parse {
        message,
        hint: Catalog::suggest_removed(raw)
            .map(|h| format!("Did you mean '{h}'?"))
            .unwrap_or_else(|| "Use `s2 describe` to list resources.".into()),
    })
}

fn parse_namespace_get(tail: &[String]) -> Result<S2Command, S2Error> {
    let Some(raw_ns) = tail.first() else {
        return Err(S2Error::Parse {
            message: "`get` requires a capability namespace path".into(),
            hint: "Try `s2 get audio.playback.volume`, `s2 get clock`, or `s2 capability.inventory`."
                .into(),
        });
    };
    let path = parse_namespace_path(raw_ns)?;
    parse_namespace_get_tail(path, &tail[1..])
}

fn parse_namespace_get_tail(path: NamespacePath, tail: &[String]) -> Result<S2Command, S2Error> {
    let node = Catalog::resolve(&path).expect("validated target");
    if path.item_key.is_none() {
        let id = ResourcePath::resolve(node.path).unwrap();
        if node.shape == Shape::Inventory {
            return parse_domain_query(id, tail).map(S2Command::Query);
        }
        if node.shape == Shape::Root
            && let Some(list) = Catalog::lookup(&format!("{}.inventory", node.path))
            && let Some(schema) = list.schema
        {
            for pair in tail
                .windows(2)
                .filter(|p| p[0].eq_ignore_ascii_case("where"))
            {
                let field = pair[1]
                    .split(['=', '<', '>', '!'])
                    .next()
                    .unwrap_or_default();
                if schema().columns.iter().any(|c| c.path == [field])
                    && !node
                        .schema
                        .is_some_and(|f| f().columns.iter().any(|c| c.path == [field]))
                {
                    return Err(S2Error::Parse {
                        message: format!("unknown field '{field}' on {}", node.path),
                        hint: format!(
                            "did you mean '{} {}'?",
                            list.path.trim_start_matches("system."),
                            join_shell_tokens(tail)
                        ),
                    });
                }
            }
        }
    }
    // Display capture/preview reads delegate options & `as <format>` through `s2_codec()`.
    if let Some((_, is_preview)) = resolve_display_watch_target(&path) {
        let mut opts = if is_preview {
            DisplayCaptureOptions::preview()
        } else {
            DisplayCaptureOptions::default()
        };

        // Support optional positional shorthand (`get display.capture 320 gray`) before codec decode.
        let mut folded = Vec::with_capacity(tail.len());
        let mut set_width = false;
        let mut set_mode = false;
        let mut idx = 0usize;
        while idx < tail.len() {
            let tok = &tail[idx];
            let low = tok.to_ascii_lowercase();
            if matches!(
                low.as_str(),
                "as" | "--as"
                    | "format"
                    | "width"
                    | "--width"
                    | "mode"
                    | "--mode"
                    | "compression"
                    | "--compression"
            ) {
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

        let decoded = decode_with_s2_codec(node.path, DisplayPreviewFrame::schema(), &folded)?;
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

    if tail.is_empty() || (tail == ["--details"] && node.shape == Shape::Root) {
        return Ok(S2Command::NamespaceGet {
            path,
            mime_hint: None,
            query: None,
            details: !tail.is_empty(),
            capture_opts: None,
            output_format: None,
        });
    }

    if (path.item_key.is_none() || node.shape == Shape::Table)
        && let Some(schema) = node.schema
    {
        let (query, details, output_format) =
            parse_schema_query_clauses(node.path, schema(), tail)?;
        return Ok(S2Command::NamespaceGet {
            path,
            mime_hint: None,
            query: Some(query),
            details,
            capture_opts: None,
            output_format,
        });
    }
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
                hint: "Example: `s2 get clipboard.content as image/png` or `as json`.".into(),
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
                hint: "Example: `s2 get clipboard.content --mime image/png`.".into(),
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
                    hint: "Example: `s2 get clipboard.content image/png`.".into(),
                });
            }
            mime_hint = Some(val.trim().to_owned());
            idx += 1;
        } else if matches!(
            path.canonical.as_str(),
            "system.clipboard.content"
        ) && mime_hint.is_none()
            && !tok.starts_with('-')
        {
            mime_hint = Some(tok.clone());
            idx += 1;
        } else {
            return Err(S2Error::Parse {
                message: format!("unexpected token `{tok}` for `get {}`", path.canonical),
                hint: format!("Inspect usage with `s2 describe {}`.", path.canonical),
            });
        }
    }

    if mime_hint.is_some() && path.canonical=="system.clipboard" {
        return Err(S2Error::Parse{message:"Clipboard status has no MIME payload".into(),hint:"Use `s2 get clipboard.content` with the requested MIME type.".into()});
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
            hint: "Example: `s2 set audio.playback.volume 0.5` or `s2 set appearance.theme dark`."
                .into(),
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
            message: format!(
                "`set {}` requires at least one value argument",
                path.canonical
            ),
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

fn parse_domain_query(domain: ResourcePath, tokens: &[String]) -> Result<DomainQuery, S2Error> {
    let schema = schema_for_domain(domain).ok_or_else(|| S2Error::Query {
        domain: domain.name().to_owned(),
        message: format!("domain `{}` does not accept row queries", domain.name()),
        hint: "Use `s2 this`, `s2 card`, or `s2 doctor` directly.".into(),
    })?;
    let domain_name = domain.name();

    let mut clauses = tokens.to_vec();
    let mut negated = false;
    if let Some(i) = clauses.windows(2).position(|pair| {
        pair[0].eq_ignore_ascii_case("without") && subcollection_schema(&pair[1]).0.is_some()
    }) {
        clauses[i] = "having".into();
        negated = true;
    }
    let decoded = decode_with_s2_codec(domain_name, schema, &clauses)?;
    reject_disallowed_clauses(&decoded, &["details", "having", "as"])?;

    let details = decoded.clauses.has_flag("details");
    let output_format = parse_as_clause(&decoded)?;
    let wire_query = decoded.query.clone();
    let mut having: Option<HavingClause> = None;

    for nested in decoded.clauses.nested_all("having") {
        match (domain, nested.target.as_str()) {
            (ResourcePath::DEVICE_INVENTORY, "system.device/k.exports")
            | (
                ResourcePath::SERVICE_INVENTORY,
                "system.service/k.dependencies" | "system.process.inventory",
            )
            | (ResourcePath::PROCESS_INVENTORY, "system.network.socket.inventory") => {
                having = Some(HavingClause {
                    negated,
                    subcollection: nested.target.clone(),
                    wire_query: nested.query.query.clone(),
                });
            }
            (_, other) => {
                return Err(S2Error::Query {
                    domain: domain_name.into(),
                    message: format!("no relationship to {other}"),
                    hint: "Try `service.inventory having dependencies where target=example`".into(),
                });
            }
        }
    }

    Ok(DomainQuery {
        domain,
        details,
        point_key: None,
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
    decoded
        .clauses
        .reject_unhandled(allowed)
        .map_err(|message| S2Error::Parse {
            message,
            hint: format!("Supported host clauses here: {}", allowed.join(", ")),
        })
}

#[cfg(test)]
mod tests;
