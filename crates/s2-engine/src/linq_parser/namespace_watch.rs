//! Namespace watch targets and their allowed clauses.

use super::*;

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
            hint: "Inspect supported operations with s2 describe <resource>.".into(),
        });
    };
    let tokens = tokenize_command_str(query_str)?;
    parse_namespace_watch_clauses(ns_target, &tokens)
}

pub(super) fn resolve_namespace_watch_target(path: &NamespacePath) -> Option<NamespaceWatchTarget> {
    if path.item_key.is_some() {
        return None;
    }
    let n = Catalog::resolve(path)?;
    if !matches!(
        n.watch?.kind,
        s2_spec::catalog::WatchKind::State | s2_spec::catalog::WatchKind::Events
    ) {
        return None;
    }
    let canonical = n.path;
    Some(NamespaceWatchTarget {
        canonical: canonical.to_owned(),
    })
}

pub(super) fn parse_namespace_watch_clauses(
    target: NamespaceWatchTarget,
    tokens: &[String],
) -> Result<WatchSpec, S2Error> {
    let contract = Catalog::lookup(&target.canonical)
        .and_then(|n| n.watch)
        .ok_or_else(|| S2Error::Parse {
            message: "Missing watch contract".into(),
            hint: "Use a watchable resource".into(),
        })?;
    let watch_schema = target
        .codec_entity()
        .and_then(|name| crate::codec::s2_codec().codec().schema(name));
    if let (Some(codec_entity), Some(schema)) = (target.codec_entity(), watch_schema) {
        let (rest, temporal) = if contract.kind == s2_spec::catalog::WatchKind::Events {
            temporal_clauses(tokens, false)?
        } else {
            (tokens.to_vec(), None)
        };
        let decoded = decode_with_s2_codec(codec_entity, schema, &rest)?;
        reject_disallowed_clauses(&decoded, &["every", "within", "changes_only", "as"])?;

        let interval = match decoded.clauses.value("every") {
            Some(raw) => parse_duration(raw)?,
            None => contract.interval,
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
    let mut interval = contract.interval;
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
