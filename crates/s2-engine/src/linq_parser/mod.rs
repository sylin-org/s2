pub(crate) mod actions;
mod namespace;
use namespace::{
    parse_namespace_get, parse_namespace_get_tail, parse_namespace_path, parse_namespace_set,
};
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
use crate::codec::{DecodedQuery, S2OutputFormat, WireFormat, codec_err_to_s2, s2_codec};
#[cfg(feature = "media")]
use crate::pipeline::{
    PipelineSource, PipelineSpec, SignalSet, default_pipeline_audio_gain,
    default_pipeline_video_interval,
};
use crate::watch::{
    ConsoleWatchTarget, DisplayWatchTarget, NamespaceWatchTarget, SpectrumWatchTarget, WatchSpec,
    default_console_watch_interval, default_watch_interval, serde_domain,
};
use crate::{ActionMode, ActionStep, S2Error};
use linqr::entity::{ColType, ColumnDef, Schema};
use linqr_wire::WireQuery;
use s2_spec::{
    AudioChannelLayout, AudioDirection, AudioSpectrumFrame, DisplayCaptureOptions,
    DisplayColorMode, DisplayCompression, DisplayPreviewFrame, NamespacePath, ResourcePath,
    SetupCategory, SpectrumOptions, WorkloadProfile, WorkloadSpec, parse_capacity_mb,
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

// Keep public command variants constructible without heap indirection.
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_format: Option<S2OutputFormat>,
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
    ActionInvoke {
        subject: NamespacePath,
        mode: ActionMode,
        steps: Vec<ActionStep>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_format: Option<S2OutputFormat>,
    },
    SelectAction {
        #[serde(with = "serde_domain")]
        source: ResourcePath,
        wire_query: WireQuery,
        mode: ActionMode,
        steps: Vec<ActionStep>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_format: Option<S2OutputFormat>,
    },
    Watch(WatchSpec),
    Query(DomainQuery),
}

impl S2Command {
    pub fn output_format(&self) -> Option<S2OutputFormat> {
        match self {
            Self::FleetExec { output_format, .. }
            | Self::ActionInvoke { output_format, .. }
            | Self::SelectAction { output_format, .. }
            | Self::NamespaceGet { output_format, .. } => *output_format,
            Self::Query(q) => q.output_format,
            _ => None,
        }
    }

    /// A receipt cannot be emitted as a row schema or row protobuf.
    /// Reject the request before any clause can dispatch an effect.
    pub fn validate_format(&self, format: Option<WireFormat>) -> Result<(), S2Error> {
        if matches!(format, Some(WireFormat::Protobuf | WireFormat::ProtoSchema))
            && !matches!(
                self,
                Self::Query(_) | Self::NamespaceGet { .. } | Self::Card
            )
        {
            return Err(S2Error::Parse {
                message: "Protobuf requires a typed row response".into(),
                hint: "Use JSON or CBOR for reports and action receipts.".into(),
            });
        }
        Ok(())
    }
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
    command_tokens(input, false)
}
fn quoted_operator(token: &str) -> bool {
    token.starts_with('"')
        && token.ends_with('"')
        && token.len() > 1
        && is_operator(&token[1..token.len() - 1])
}
fn is_operator(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "then" | "also" | "plan" | "do" | "and" | "or" | "as" | "watch" | "(" | ")"
    )
}
pub(crate) fn command_tokens(input: &str, protect: bool) -> Result<Vec<String>, S2Error> {
    let mut quoted = false;
    let finish = |s: String, q: bool| {
        if protect && q && is_operator(&s) {
            format!("\"{s}\"")
        } else {
            s
        }
    };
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
                    quoted = true;
                    in_token = true;
                }
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(finish(std::mem::take(&mut current), quoted));
                        quoted = false;
                        in_token = false;
                    }
                }
                '(' | ')' => {
                    if in_token {
                        tokens.push(finish(std::mem::take(&mut current), quoted));
                        quoted = false;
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
        tokens.push(finish(current, quoted));
    }
    Ok(tokens)
}

/// Parses a full S² command string into a typed [`S2Command`].
pub fn parse_command_str(input: &str) -> Result<S2Command, S2Error> {
    let tokens = command_tokens(input, true)?;
    parse_tokens(&tokens)
}

fn reject_query_flags(tokens: &[String]) -> Result<(), S2Error> {
    for token in tokens {
        let option = token.split('=').next().unwrap_or_default();
        let Some(name) = option.strip_prefix("--") else {
            continue;
        };
        let canonical = match name.to_ascii_lowercase().as_str() {
            "as" | "mime" => "as <format> for output or mime=<type> for clipboard content",
            "changes-only" | "changes_only" => "changes_only",
            "no-initial" | "no_initial" => "no_initial",
            "details" | "every" | "interval" | "within" | "timeout" | "for" | "format"
            | "width" | "mode" | "compression" | "bins" | "channels" | "layout" | "gain" | "hw"
            | "bitrate" | "audio" | "video" | "loop" => name,
            _ => continue,
        };
        return Err(S2Error::Parse {
            message: format!("Retired query flag {option}"),
            hint: format!("Use {canonical} instead of {option}."),
        });
    }
    Ok(())
}

/// Parses a domain-relative Shell-Native LINQ query string (e.g. from Web `?q=...`).
pub fn parse_domain_query_str(
    domain: ResourcePath,
    query_str: &str,
) -> Result<DomainQuery, S2Error> {
    let tokens = tokenize_command_str(query_str)?;
    reject_query_flags(&tokens)?;
    parse_domain_query(domain, &tokens)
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

    reject_query_flags(tokens)?;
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
            if parts.len() + 1 >= crate::admission::MAX_CLAUSES {
                return Err(S2Error::Parse {
                    message: format!(
                        "A batch can have at most {} clauses",
                        crate::admission::MAX_CLAUSES
                    ),
                    hint: "Submit smaller batches.".into(),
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
                hint: "Try `s2 fleet/all doctor`, `s2 fleet/all package.updates`, `s2 fleet/all update plan install`, or `s2 fleet/office-laptop get power`.".into(),
            });
        }
        if tail.first().is_some_and(|t| {
            t.eq_ignore_ascii_case("suitable") || t.eq_ignore_ascii_case("recommend")
        }) {
            return parse_workload_recommend(target_host, &tail[1..]);
        }
        let (inner_cmd, output_format) = if tail.is_empty() {
            ("this".to_owned(), None)
        } else {
            let inner = if matches!(
                tail[0].as_str(),
                "global" | "scope=global" | "per_host" | "scope=per_host"
            ) {
                &tail[1..]
            } else {
                tail
            };
            if inner.first().is_some_and(|t| t.starts_with("fleet/")) {
                return Err(S2Error::Parse {
                    message: "Nested fleet scopes are unsupported".into(),
                    hint: "Use a single fleet scope.".into(),
                });
            }
            let member = parse_single_clause(inner)?;
            if tail
                .first()
                .is_some_and(|w| matches!(w.as_str(), "global" | "scope=global"))
                && matches!(
                    member,
                    S2Command::ActionInvoke { .. }
                        | S2Command::SelectAction { .. }
                        | S2Command::NamespaceSet { .. }
                )
            {
                return Err(S2Error::Parse {
                    message: "Global merges cannot feed actions".into(),
                    hint: "Use per_host for a plan or operation.".into(),
                });
            }
            (join_shell_tokens(tail), member.output_format())
        };
        return Ok(S2Command::FleetExec {
            target_host,
            inner_cmd,
            output_format,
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

    actions::retired(slice)?;
    if head == "get" {
        return parse_namespace_get(tail);
    }
    if head == "run" {
        return Err(S2Error::Parse {
            message: "The run prefix has been retired".into(),
            hint: "Use power do reboot to execute or power plan reboot to preview.".into(),
        });
    }
    if head == "set" {
        return parse_namespace_set(tail, false);
    }
    if head == "plan" && tail.first().is_some_and(|s| s.eq_ignore_ascii_case("set")) {
        return parse_namespace_set(&tail[1..], true);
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

    if let Some(cmd) = actions::parse_action_pipeline(slice)? {
        return Ok(cmd);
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

fn join_shell_tokens(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|tok| {
            if quoted_operator(tok) {
                return tok.clone();
            }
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
