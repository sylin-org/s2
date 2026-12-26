use super::fleet::harvest_wol_nics_from_response;
use super::meta::parse_domain_or_404;
use super::watch::dispatch_watch_spec_response;
use crate::auth::{
    MaybeConnectInfo, check_command_policy, command_contains_mutation, force_dry_run,
    resolve_caller_ring_and_validate,
};
use crate::{ApiError, AppState, ErrorBody, run_engine_blocking};
use axum::Json;
use axum::body::Body;
use axum::extract::{Query, State, rejection::JsonRejection};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use linqr_wire::{WireQuery, WireResponse, WireSeekPage};
use s2_engine::{
    S2Command, S2Engine, S2Error, S2OutputFormat, S2Response, WireFormat, parse_command_str,
};
use s2_spec::{CanonicalDomain, NamespaceValue, PolicyVerb, TrustRing};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

fn extract_encoder_from_blob_preview(preview: &str) -> Option<&str> {
    let inner = preview.rsplit_once('(')?.1.strip_suffix(')')?;
    let last = inner.rsplit(',').next()?.trim();
    if last.contains('/') && !last.is_empty() {
        Some(last)
    } else {
        None
    }
}

fn parse_wire_format_param(raw: &str) -> Result<WireFormat, ApiError> {
    WireFormat::parse(raw).ok_or_else(|| {
        ApiError::bad_request(
            "parse",
            format!("unsupported wire output format `{raw}`"),
            "Supported wire formats: json, ndjson, cbor, cbor-seq, protobuf (pb), proto.",
        )
    })
}

fn resolve_domain_wire_format(
    query_as: Option<&str>,
    cmd_output_format: Option<S2OutputFormat>,
    accept_header: Option<&str>,
) -> Result<Option<WireFormat>, ApiError> {
    if let Some(raw_as) = query_as.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(Some(parse_wire_format_param(raw_as)?));
    }
    if let Some(wf) = cmd_output_format.and_then(S2OutputFormat::as_wire_format) {
        return Ok(Some(wf));
    }
    Ok(accept_header.and_then(WireFormat::from_accept_header))
}

pub(super) fn proto_schema_response(engine: &S2Engine, entity: &str) -> Result<Response, ApiError> {
    let proto = engine.proto_schema(entity)?;
    Ok((
        [(header::CONTENT_TYPE, "text/x-protobuf; charset=utf-8")],
        proto,
    )
        .into_response())
}

fn binary_wire_response(mime: &'static str, bytes: Vec<u8>) -> Response {
    let mut resp = Response::new(Body::from(bytes));
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, header::HeaderValue::from_static(mime));
    resp
}

fn encode_s2_response_wire(
    engine: &S2Engine,
    resp: S2Response,
    wire_fmt: Option<WireFormat>,
) -> Result<Response, ApiError> {
    use S2Response::{Card, QueryPage, QueryResult, ScalarCount, ScalarExists};
    use WireFormat::{ProtoSchema, Protobuf, Sse};
    use linqr_codec::WireFraming::{BareRows, TaggedAnswer};

    let format = wire_fmt.unwrap_or(WireFormat::Json);
    let encode_error = |e: serde_json::Error| ApiError::from_s2(S2Error::Adapter(e.to_string()));
    let answer = match (format, resp) {
        // V1 JSON always returns the original S² envelope.
        (WireFormat::Json | WireFormat::MultipartMixedReplace, response) => return Ok(Json(response).into_response()),
        (ProtoSchema, QueryResult { domain, .. } | QueryPage { domain, .. }) => return proto_schema_response(engine, &domain),
        (ProtoSchema, Card(_)) => return proto_schema_response(engine, "lan"),
        (ProtoSchema, _) => return Err(ApiError::bad_request(
            "parse", "proto3 schema output requires a typed entity domain",
            "Fetch a schema directly via GET /api/v1/proto/{entity} (e.g. processes, services, metrics).",
        )),
        (Protobuf, Card(card)) => {
            let row = serde_json::to_value(card).map_err(encode_error)?;
            return Ok(binary_wire_response(format.as_mime(), engine.encode_rows_for("lan", &[row], format)?));
        }
        (Protobuf, QueryResult { domain, rows, .. }) => {
            return Ok(binary_wire_response(format.as_mime(), engine.encode_rows_for(&domain, &rows, format)?));
        }
        (Protobuf, _) => return Err(ApiError::bad_request(
            "parse", "protobuf encoding requires a typed entity query result",
            "Query a typed domain (e.g. GET /api/v1/s2?c=processes%20as%20protobuf) or use `as cbor`.",
        )),
        (_, QueryResult { rows, .. }) => WireResponse::Rows(rows),
        (_, QueryPage { rows, next_cursor, has_more, .. }) => WireResponse::Page(WireSeekPage {
            items: rows, next_cursor, has_more,
        }),
        (_, ScalarCount { count, .. }) => WireResponse::Count(count),
        (_, ScalarExists { exists, .. }) => WireResponse::Exists(exists),
        (Sse, response) => return Ok(Json(response).into_response()),
        // Reports and mutation receipts are single S² documents.
        (_, response) => {
            let bytes = encode_document(&response, format).map_err(encode_error)?;
            return Ok(binary_wire_response(format.as_mime(), bytes));
        }
    };
    let mut bytes = Vec::new();
    // V1 SSE carries one tagged answer. Other row streams use bare records.
    let framing = if format == Sse { TaggedAnswer } else { BareRows };
    format.write_with(&answer, framing, &mut bytes)
        .map_err(|e| ApiError::from_s2(S2Error::Adapter(e.to_string())))?;
    Ok(binary_wire_response(format.as_mime(), bytes))
}

pub(super) fn encode_document(doc: &impl serde::Serialize, format: WireFormat) -> serde_json::Result<Vec<u8>> {
    if format == WireFormat::Ndjson {
        let mut bytes = serde_json::to_vec(doc)?;
        bytes.push(b'\n');
        return Ok(bytes);
    }
    debug_assert!(matches!(format, WireFormat::Cbor | WireFormat::CborSeq));
    Ok(linqr_codec::wire::cbor::encode_cbor_seq_item(&serde_json::to_value(doc)?))
}

fn is_raw_blob_output_format(fmt: S2OutputFormat) -> bool {
    matches!(
        fmt,
        S2OutputFormat::TextPlain
            | S2OutputFormat::TextAnsi
            | S2OutputFormat::ImagePng
            | S2OutputFormat::ImageJpeg
            | S2OutputFormat::AudioWav
            | S2OutputFormat::AudioAac
            | S2OutputFormat::AudioMp3
            | S2OutputFormat::VideoMp4
    )
}

fn negotiate_v1_blob_accept(accept_header: Option<&str>) -> (Option<String>, bool) {
    let Some(raw_accept) = accept_header else {
        return (None, false);
    };

    let mut json_or_html_q: Option<f32> = None;
    let mut best_blob: Option<(String, f32)> = None;

    for part in raw_accept.split(',') {
        let mut segments = part.split(';');
        let media = segments.next().unwrap_or("").trim().to_ascii_lowercase();
        if media.is_empty() {
            continue;
        }
        let mut q = 1.0f32;
        for param in segments {
            let p = param.trim();
            if let Some(val) = p
                .strip_prefix("q=")
                .or_else(|| p.strip_prefix("Q="))
                && let Ok(parsed) = val.trim().parse::<f32>()
            {
                q = parsed;
            }
        }
        if q <= 0.0 {
            continue;
        }
        if media == "application/json" || media.ends_with("+json") || media == "text/html" {
            json_or_html_q = Some(json_or_html_q.map_or(q, |cur| cur.max(q)));
        } else if media == "image/*"
            || media.starts_with("image/")
            || media == "text/plain"
            || media == "text/x-ansi"
            || media == "application/octet-stream"
        {
            match &best_blob {
                Some((cur_m, cur_q))
                    if *cur_q > q || (*cur_q == q && !cur_m.ends_with("/*")) => {}
                _ => best_blob = Some((media, q)),
            }
        }
    }

    let wants_raw = match (&best_blob, json_or_html_q) {
        (Some((_, bq)), Some(jq)) => *bq > jq,
        (Some(_), None) => true,
        _ => false,
    };
    let mime_hint = if wants_raw {
        best_blob.and_then(|(m, _)| match m.as_str() {
            "image/png" | "image/jpeg" | "text/plain" | "text/x-ansi" => Some(m),
            _ => None,
        })
    } else {
        None
    };

    (mime_hint, wants_raw)
}

fn blob_raw_response(report: &s2_spec::NamespaceReadReport) -> Option<Response> {
    let NamespaceValue::Blob {
        mime,
        preview,
        raw_bytes,
        text,
        ..
    } = &report.value
    else {
        return None;
    };
    let payload = if !raw_bytes.is_empty() {
        raw_bytes.clone()
    } else if let Some(t) = text.as_deref() {
        t.as_bytes().to_vec()
    } else {
        Vec::new()
    };
    let mut http_resp = Response::new(Body::from(payload));
    if let Ok(ct) = header::HeaderValue::from_str(mime) {
        http_resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    if mime.starts_with("image/") || report.namespace.starts_with("system.console") {
        http_resp.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
    }
    if let Some(encoder) = extract_encoder_from_blob_preview(preview)
        && let Ok(val) = header::HeaderValue::from_str(encoder)
    {
        http_resp
            .headers_mut()
            .insert(header::HeaderName::from_static("x-s2-encoder"), val);
    }
    Some(http_resp)
}

#[derive(Debug, Deserialize)]
struct WireExecPayload {
    #[serde(
        default = "s2_spec::default_wire_query_version",
        alias = "protocol_version"
    )]
    version: u32,
    domain: String,
    #[serde(default)]
    point_key: Option<String>,
    #[serde(default, alias = "query")]
    wire_query: WireQuery,
    #[serde(default)]
    details: bool,
}

pub(super) fn execute_command_for_caller(
    eng: &S2Engine,
    parsed: S2Command,
    caller_ring: TrustRing,
    read_only: bool,
) -> Result<S2Response, S2Error> {
    let eng = &eng.for_caller(caller_ring, read_only);
    match parsed {
        S2Command::DescribeDomain(domain) => {
            Ok(S2Response::DescribeDomain(eng.permitted_domain(domain)))
        }
        S2Command::DescribeNamespace(path) => {
            Ok(S2Response::DescribeNamespace(
                eng.describe_namespace_for_caller(&path, caller_ring, read_only)?,
            ))
        }
        S2Command::NamespaceGet {path, query, details,..} if matches!(path.canonical.as_str(),"system.capability"|"system.capability.inventory") || path.collection.as_deref()==Some("system.capability") => {
            eng.catalog_read(&path,query.unwrap_or_default(),details,caller_ring,read_only)
        }
        S2Command::Query(dq) if dq.domain == CanonicalDomain::Capabilities => {
            let details = dq.details || dq.point_key.is_some();
            eng.execute_capabilities_for_caller(
                dq.wire_query,
                dq.point_key.as_deref(),
                details,
                caller_ring,
                read_only,
            )
        }
        other => eng.execute_command(other),
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct S2V1QueryParams {
    c: Option<String>,
    cmd: Option<String>,
    #[serde(rename = "as")]
    r#as: Option<String>,
    format: Option<String>,
    wire: Option<String>,
    mime: Option<String>,
}

#[allow(clippy::too_many_arguments)]
async fn execute_parsed_command_response(
    state: &AppState,
    mut parsed: S2Command,
    caller_ring: TrustRing,
    explicit_as: Option<&str>,
    explicit_mime: Option<&str>,
    accept: Option<&str>,
    allow_watch_stream: bool,
    allow_raw_blob: bool,
) -> Result<Response, ApiError> {
    let explicit_trimmed = explicit_as.map(str::trim).filter(|s| !s.is_empty());
    let explicit_mime_trimmed = explicit_mime.map(str::trim).filter(|s| !s.is_empty());

    if allow_watch_stream && let S2Command::Watch(mut spec) = parsed {
        if let Some(raw_fmt) = explicit_trimmed {
            let fmt = S2OutputFormat::parse(raw_fmt)?;
            spec.output_format = Some(fmt);
            if let Some(ref mut pipeline) = spec.pipeline {
                pipeline.output = fmt;
            }
        }
        return dispatch_watch_spec_response(state, spec, caller_ring, accept).await;
    }

    let read_only = state.is_effective_read_only();
    check_command_policy(state.engine.as_ref(), &parsed, caller_ring, read_only)?;
    if read_only && command_contains_mutation(&parsed) {
        return Err(state.mutation_blocked_error());
    }

    let mut explicit_wire_str: Option<&str> = None;
    let mut explicit_raw_blob = false;
    let mut explicit_raw_format: Option<S2OutputFormat> = None;

    if let Some(raw_fmt) = explicit_trimmed {
        if allow_raw_blob && raw_fmt.eq_ignore_ascii_case("raw") {
            explicit_raw_blob = true;
        } else if allow_raw_blob
            && let Ok(parsed_fmt) = S2OutputFormat::parse(raw_fmt)
            && is_raw_blob_output_format(parsed_fmt)
        {
            explicit_raw_blob = true;
            explicit_raw_format = Some(parsed_fmt);
        } else {
            explicit_wire_str = Some(raw_fmt);
        }
    }

    let (accept_blob_mime, accept_wants_blob) = if allow_raw_blob {
        negotiate_v1_blob_accept(accept)
    } else {
        (None, false)
    };

    if allow_raw_blob
        && let S2Command::NamespaceGet {
            ref mut mime_hint,
            ref mut output_format,
            ..
        } = parsed
    {
        if let Some(m) = explicit_mime_trimmed {
            if mime_hint.is_none() {
                *mime_hint = Some(m.to_owned());
            }
            if output_format.is_none()
                && let Ok(fmt) = S2OutputFormat::parse(m)
                && is_raw_blob_output_format(fmt)
            {
                *output_format = Some(fmt);
            }
        }
        if let Some(fmt) = explicit_raw_format {
            if output_format.is_none() {
                *output_format = Some(fmt);
            }
            if mime_hint.is_none() {
                *mime_hint = Some(fmt.as_mime().to_owned());
            }
        } else if let Some(fmt) = (*output_format).filter(|f| is_raw_blob_output_format(*f)) {
            if mime_hint.is_none() {
                *mime_hint = Some(fmt.as_mime().to_owned());
            }
        } else if accept_wants_blob
            && output_format.is_none()
            && let Some(ref m) = accept_blob_mime
        {
            if mime_hint.is_none() {
                *mime_hint = Some(m.clone());
            }
            if let Ok(fmt) = S2OutputFormat::parse(m) {
                *output_format = Some(fmt);
            }
        }
    }

    let cmd_output_format = match &parsed {
        S2Command::Query(dq) => dq.output_format,
        S2Command::NamespaceGet { output_format, .. } => *output_format,
        _ => None,
    };

    let wire_fmt = resolve_domain_wire_format(explicit_wire_str, cmd_output_format, accept)?;
    if wire_fmt == Some(WireFormat::ProtoSchema)
        && let S2Command::Query(ref dq) = parsed
    {
        return proto_schema_response(state.engine.as_ref(), dq.domain.name());
    }

    let wants_raw_blob = allow_raw_blob
        && !matches!(
            wire_fmt,
            Some(
                WireFormat::Cbor
                    | WireFormat::CborSeq
                    | WireFormat::Protobuf
                    | WireFormat::Ndjson
                    | WireFormat::ProtoSchema
            )
        )
        && (explicit_raw_blob
            || cmd_output_format.is_some_and(is_raw_blob_output_format)
            || (wire_fmt.is_none() && accept_wants_blob));

    let resp = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
        let resp = execute_command_for_caller(eng, parsed, caller_ring, read_only)?;
        harvest_wol_nics_from_response(eng, "", &resp);
        Ok(resp)
    })
    .await?;

    if let S2Response::WatchRequired(spec) = resp {
        return Err(ApiError::watch_required(&spec));
    }

    if wants_raw_blob
        && let S2Response::NamespaceRead(ref report) = resp
        && let Some(http_resp) = blob_raw_response(report)
    {
        return Ok(http_resp);
    }

    encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt)
}

pub(crate) async fn s2_v1_get_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    Query(params): Query<S2V1QueryParams>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let raw_cmd = params
        .c
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            params
                .cmd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let Some(cmd_str) = raw_cmd else {
        return Err(ApiError::bad_request(
            "parse",
            "missing `c` query parameter for GET /api/v1/s2",
            "Pass an S² command in `?c=<command>`, e.g. GET /api/v1/s2?c=card or GET /api/v1/s2?c=watch%20update.",
        ));
    };

    let parsed = parse_command_str(cmd_str)?;

    // Strict CSRF safety: HTTP GET must never execute live state mutations.
    if command_contains_mutation(&parsed) {
        return Err(ApiError::method_not_allowed(
            "live mutations are not allowed via GET /api/v1/s2",
            "GET /api/v1/s2 only executes reads, queries, --dry-run plans, and watch streams. Use POST /api/v1/s2 with JSON body {\"c\": \"...\"} for live mutations.",
        ));
    }

    let caller_ring =
        resolve_caller_ring_and_validate(&state.engine, connect_info, &headers, false).await?;
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    let explicit_as = params
        .r#as
        .as_deref()
        .or(params.wire.as_deref())
        .or(params.format.as_deref());
    let explicit_mime = params.mime.as_deref();

    execute_parsed_command_response(
        &state,
        parsed,
        caller_ring,
        explicit_as,
        explicit_mime,
        accept,
        true,
        true,
    )
    .await
}

pub(crate) async fn s2_v1_post_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<Response, ApiError> {
    let caller_ring =
        resolve_caller_ring_and_validate(&state.engine, connect_info, &headers, true).await?;
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    let Json(val) = payload.map_err(|rej| {
        ApiError::from_json_rejection(
            rej,
            "Send JSON body {\"c\": \"run update.run --dry-run\"} OR {\"version\": 1, \"domain\": \"services\", \"wire_query\": {...}}.",
        )
    })?;

    let Some(obj) = val.as_object() else {
        return Err(ApiError::bad_request(
            "parse",
            "POST /api/v1/s2 expects a JSON object",
            "Send JSON body {\"c\": \"...\"} (or {\"cmd\": \"...\", \"dry_run\": bool, \"format\": \"...\"}) OR {\"version\": 1, \"domain\": \"...\", \"wire_query\": {...}}.",
        ));
    };

    let explicit_as = obj
        .get("as")
        .or_else(|| obj.get("format"))
        .and_then(Value::as_str);

    if let Some(cmd_val) = obj.get("c").or_else(|| obj.get("cmd")) {
        let Some(cmd_str) = cmd_val
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(ApiError::bad_request(
                "parse",
                "missing or empty `c` command string in POST /api/v1/s2 body",
                "Example: {\"c\": \"run update.run --dry-run\"} or {\"c\": \"fleet/all packages.updates\"}.",
            ));
        };

        let dry_run = match obj.get("dry_run") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                return Err(ApiError::bad_request(
                    "parse",
                    "`dry_run` field must be a boolean",
                    "Example: {\"c\": \"run update.run\", \"dry_run\": true}.",
                ));
            }
        };

        let mut parsed = parse_command_str(cmd_str)?;
        if dry_run {
            force_dry_run(&mut parsed);
        }

        return execute_parsed_command_response(
            &state,
            parsed,
            caller_ring,
            explicit_as,
            None,
            accept,
            false,
            true,
        )
        .await;
    }

    if obj.contains_key("domain") {
        let read_only = state.is_effective_read_only();
        let wire_fmt = resolve_domain_wire_format(explicit_as, None, accept)?;
        let wire_req: WireExecPayload = serde_json::from_value(val).map_err(|e| {
            ApiError::bad_request(
                "parse",
                format!("invalid wire query payload: {e}"),
                "Expected {\"version\": 1, \"domain\": \"services\", \"point_key\": null, \"wire_query\": {...}}.",
            )
        })?;
        if wire_req.version == s2_spec::RESOURCE_QUERY_PROTOCOL_VERSION {
            let resp = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
                eng.for_caller(caller_ring, read_only).execute_resource_query(&wire_req.domain, wire_req.wire_query,
                    wire_req.point_key.as_deref(), wire_req.details, caller_ring, read_only)
            }).await?;
            return encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt);
        }
        if wire_req.version != s2_spec::WIRE_QUERY_PROTOCOL_VERSION {
            return Err(ApiError::new(
                StatusCode::UPGRADE_REQUIRED,
                ErrorBody::simple(
                    "unsupported_version",
                    format!(
                        "unsupported wire query protocol version {}; supported version is {}",
                        wire_req.version,
                        s2_spec::WIRE_QUERY_PROTOCOL_VERSION
                    ),
                    format!(
                        "Send `version`: {} in structured POST /api/v1/s2 wire_query requests.",
                        s2_spec::WIRE_QUERY_PROTOCOL_VERSION
                    ),
                ),
            ));
        }
        let canonical = parse_domain_or_404(&wire_req.domain)?;
        if canonical != CanonicalDomain::Capabilities {
            let policy_target = format!("system.telemetry.{}", canonical.name());
            state
                .engine
                .check_policy(&policy_target, PolicyVerb::Read, caller_ring, read_only)
                .map_err(ApiError::from)?;
        }
        if wire_fmt == Some(WireFormat::ProtoSchema) {
            return proto_schema_response(state.engine.as_ref(), canonical.name());
        }
        let details = wire_req.details || wire_req.point_key.is_some();
        let resp = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
            if canonical == CanonicalDomain::Capabilities {
                eng.execute_capabilities_for_caller(
                    wire_req.wire_query,
                    wire_req.point_key.as_deref(),
                    details,
                    caller_ring,
                    read_only,
                )
            } else {
                eng.for_caller(caller_ring, read_only).execute_wire_query_with_details(
                    canonical,
                    wire_req.wire_query,
                    wire_req.point_key.as_deref(),
                    details,
                )
            }
        })
        .await?;
        return encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt);
    }

    Err(ApiError::bad_request(
        "parse",
        "missing `c`/`cmd` or `domain` field in POST /api/v1/s2 body",
        "Send {\"c\": \"services where status=up\"} OR {\"version\": 1, \"domain\": \"devices\", \"wire_query\": {...}}.",
    ))
}

#[cfg(test)]
mod page_tests {
    use super::*;

    #[tokio::test]
    async fn scalar_count_and_exists_use_unified_wire_format_write() {
        let engine = S2Engine::new(Arc::new(s2_engine::FixtureAdapter));
        for (result, answer) in [
            (S2Response::ScalarCount { domain: "services".into(), count: 0 }, WireResponse::Count(0)),
            (S2Response::ScalarExists { domain: "services".into(), exists: false }, WireResponse::Exists(false)),
        ] {
            for format in [WireFormat::Cbor, WireFormat::CborSeq, WireFormat::Ndjson, WireFormat::Sse] {
                let response = encode_s2_response_wire(&engine, result.clone(), Some(format)).unwrap();
                assert_eq!(response.headers()[header::CONTENT_TYPE], format.as_mime());
                let bytes = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
                let mut expected = Vec::new();
                format.write(&answer, &mut expected).unwrap();
                assert_eq!(bytes.as_ref(), expected);
            }
        }
    }

    #[tokio::test]
    async fn page_formats_preserve_continuation_and_v1_json_envelope() {
        let engine = S2Engine::new(Arc::new(s2_engine::FixtureAdapter));
        let page = engine.execute_str("services orderby id take 1 page").unwrap();
        let S2Response::QueryPage { rows, next_cursor, has_more, .. } = &page else {
            panic!("expected a page");
        };
        assert!(*has_more && next_cursor.is_some());
        for format in [WireFormat::Json,WireFormat::Cbor,WireFormat::CborSeq,WireFormat::Ndjson,WireFormat::Sse] {
            let response = encode_s2_response_wire(&engine,page.clone(),Some(format)).unwrap();
            let bytes = axum::body::to_bytes(response.into_body(), 1024*1024).await.unwrap();
            if format == WireFormat::Json {
                assert_eq!(serde_json::from_slice::<S2Response>(&bytes).unwrap(),page);
            } else {
                let mut expected = Vec::new();
                format.write(&linqr_wire::WireResponse::Page(linqr_wire::WireSeekPage {
                    items: rows.clone(), next_cursor: next_cursor.clone(), has_more: *has_more,
                }), &mut expected).unwrap();
                assert_eq!(bytes.as_ref(), expected);
            }
        }
    }
}
