use super::watch::dispatch_watch_spec_response;
use crate::auth::{MaybeConnectInfo, resolve_caller_ring_and_validate};
use crate::{ApiError, AppState, ErrorBody, run_engine_blocking};
use axum::Json;
use axum::body::Body;
use axum::extract::{Query, State, rejection::JsonRejection};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use linqr_wire::{WireResponse, WireSeekPage};
use s2_engine::{
    S2Command, S2Engine, S2Error, S2OutputFormat, S2Response, WireFormat, parse_command_str,
};
use s2_spec::{NamespaceValue, PolicyVerb, TrustRing};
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
        (WireFormat::Json | WireFormat::MultipartMixedReplace, response) => {
            return Ok(Json(response).into_response());
        }
        (ProtoSchema, QueryResult { domain, .. } | QueryPage { domain, .. }) => {
            return proto_schema_response(engine, &domain);
        }
        (ProtoSchema, Card(_)) => return proto_schema_response(engine, "system.host.card"),
        (ProtoSchema, _) => {
            return Err(ApiError::bad_request(
                "parse",
                "proto3 schema output requires a typed entity domain",
                "Fetch a schema directly via GET /api/v1/proto/{resource} (e.g. system.service.inventory).",
            ));
        }
        (Protobuf, Card(card)) => {
            let row = serde_json::to_value(card).map_err(encode_error)?;
            return Ok(binary_wire_response(
                format.as_mime(),
                engine.encode_rows_for("system.host.card", &[row], format)?,
            ));
        }
        (Protobuf, QueryResult { domain, rows, .. }) => {
            return Ok(binary_wire_response(
                format.as_mime(),
                engine.encode_rows_for(&domain, &rows, format)?,
            ));
        }
        (Protobuf, _) => {
            return Err(ApiError::bad_request(
                "parse",
                "protobuf encoding requires a typed entity query result",
                "Query a typed domain (e.g. GET /api/v1/s2?c=system.process.inventory%20as%20protobuf) or use `as cbor`.",
            ));
        }
        (_, QueryResult { rows, .. }) => WireResponse::Rows(rows),
        (
            _,
            QueryPage {
                rows,
                next_cursor,
                has_more,
                ..
            },
        ) => WireResponse::Page(WireSeekPage {
            items: rows,
            next_cursor,
            has_more,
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
    let framing = if format == Sse {
        TaggedAnswer
    } else {
        BareRows
    };
    format
        .write_with(&answer, framing, &mut bytes)
        .map_err(|e| ApiError::from_s2(S2Error::Adapter(e.to_string())))?;
    Ok(binary_wire_response(format.as_mime(), bytes))
}

pub(super) fn encode_document(
    doc: &impl serde::Serialize,
    format: WireFormat,
) -> serde_json::Result<Vec<u8>> {
    if format == WireFormat::Ndjson {
        let mut bytes = serde_json::to_vec(doc)?;
        bytes.push(b'\n');
        return Ok(bytes);
    }
    debug_assert!(matches!(format, WireFormat::Cbor | WireFormat::CborSeq));
    Ok(linqr_codec::wire::cbor::encode_cbor_seq_item(
        &serde_json::to_value(doc)?,
    ))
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
            if let Some(val) = p.strip_prefix("q=").or_else(|| p.strip_prefix("Q="))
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
                Some((cur_m, cur_q)) if *cur_q > q || (*cur_q == q && !cur_m.ends_with("/*")) => {}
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandPayload {
    cmd: String,
    #[serde(default)]
    dry_run: bool,
}

pub(super) fn execute_command_for_caller(
    eng: &S2Engine,
    parsed: S2Command,
    caller_ring: TrustRing,
    read_only: bool,
) -> Result<S2Response, S2Error> {
    eng.for_caller(caller_ring, read_only)
        .execute_command(parsed)
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct CommandParams {
    c: Option<String>,
    cmd: Option<String>,
    #[serde(rename = "as")]
    r#as: Option<String>,
    format: Option<String>,
    wire: Option<String>,
    mime: Option<String>,
}

// The two HTTP verbs supply separate stream and blob permissions alongside content negotiation.
#[allow(clippy::too_many_arguments)]
async fn execute_parsed_command_response(
    state: &AppState,
    mut parsed: S2Command,
    caller_ring: TrustRing,
    explicit_as: Option<&str>,
    explicit_mime: Option<&str>,
    accept: Option<&str>,
    post_cmd: Option<&str>,
    allow_raw_blob: bool,
) -> Result<Response, ApiError> {
    let explicit_trimmed = explicit_as.map(str::trim).filter(|s| !s.is_empty());
    let explicit_mime_trimmed = explicit_mime.map(str::trim).filter(|s| !s.is_empty());

    let read_only = state.is_effective_read_only();
    let plan = parsed.plan()?;
    // Caller policy takes precedence over the local safety lock.
    if read_only && plan.mutates() {
        plan.authorize(&state.engine, caller_ring, false)?;
        return Err(state.mutation_blocked_error());
    }
    plan.authorize(&state.engine, caller_ring, read_only)?;
    if post_cmd.is_none()
        && let S2Command::Watch(mut spec) = parsed
    {
        if let Some(raw_fmt) = explicit_trimmed {
            let fmt = S2OutputFormat::parse(raw_fmt)?;
            spec.output_format = Some(fmt);
            if let Some(ref mut pipeline) = spec.pipeline {
                pipeline.output = fmt;
            }
        }
        return dispatch_watch_spec_response(state, spec, caller_ring, accept).await;
    }

    if plan.streams() {
        let url = post_cmd
            .filter(|_| explicit_trimmed.is_none())
            .and_then(|text| parsed.watch_url(text));
        return Err(ApiError::watch_required(url));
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
        S2Command::ActionInvoke { output_format, .. }
        | S2Command::SelectAction { output_format, .. } => *output_format,
        S2Command::Query(dq) => dq.output_format,
        S2Command::NamespaceGet { output_format, .. } => *output_format,
        _ => None,
    };

    let wire_fmt = resolve_domain_wire_format(explicit_wire_str, cmd_output_format, accept)?;
    if wire_fmt == Some(WireFormat::ProtoSchema)
        && let S2Command::Query(ref dq) = parsed
    {
        return proto_schema_response(
            &state.engine.for_caller(caller_ring, read_only),
            dq.domain.name(),
        );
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
        execute_command_for_caller(eng, parsed, caller_ring, read_only)
    })
    .await?;

    if wants_raw_blob
        && let S2Response::NamespaceRead(ref report) = resp
        && let Some(http_resp) = blob_raw_response(report)
    {
        return Ok(http_resp);
    }

    encode_s2_response_wire(
        &state.engine.for_caller(caller_ring, read_only),
        resp,
        wire_fmt,
    )
}

pub(crate) async fn s2_get_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    Query(params): Query<CommandParams>,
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
    if parsed.plan()?.mutates() {
        return Err(ApiError::method_not_allowed(
            "live mutations are not allowed via GET /api/v1/s2",
            "GET /api/v1/s2 only executes reads, queries, plans, and watch streams. Use POST /api/v1/s2 with JSON body {\"cmd\": \"...\"} for live mutations.",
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
        None,
        true,
    )
    .await
}

pub(crate) async fn s2_post_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<Response, ApiError> {
    let caller_ring =
        resolve_caller_ring_and_validate(&state.engine, connect_info, &headers, true).await?;
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    const HINT: &str =
        r#"Send {"cmd":"doctor"} or {"resource":"system.service.inventory","wire_query":{}}."#;
    let Json(mut payload) = payload.map_err(|rej| ApiError::from_json_rejection(rej, HINT))?;
    let invalid = |e: serde_json::Error| ApiError::bad_request("parse", e.to_string(), HINT);
    let obj = payload
        .as_object_mut()
        .ok_or_else(|| ApiError::bad_request("parse", "Expected an object", HINT))?;
    let format = obj
        .remove("as")
        .or_else(|| obj.remove("format"))
        .map(serde_json::from_value::<String>)
        .transpose()
        .map_err(invalid)?;
    if obj.contains_key("cmd") {
        let command: CommandPayload = serde_json::from_value(payload).map_err(invalid)?;
        if command.cmd.trim().is_empty() {
            return Err(ApiError::bad_request(
                "parse",
                "Expected a non-empty cmd",
                HINT,
            ));
        }
        let mut parsed = parse_command_str(command.cmd.trim())?;
        if command.dry_run {
            parsed.preview()?;
        }
        return execute_parsed_command_response(
            &state,
            parsed,
            caller_ring,
            format.as_deref(),
            None,
            accept,
            Some(command.cmd.trim()),
            true,
        )
        .await;
    }
    let version = s2_spec::RESOURCE_QUERY_PROTOCOL_VERSION;
    if obj.get("version").is_some_and(|v| v != version) {
        return Err(ApiError::new(
            StatusCode::UPGRADE_REQUIRED,
            ErrorBody::simple(
                "unsupported_version",
                format!("Unsupported resource query version. Expected {version}."),
                HINT,
            ),
        ));
    }
    let request: s2_spec::ResourceWireQuery = serde_json::from_value(payload).map_err(invalid)?;
    let wire_fmt = resolve_domain_wire_format(format.as_deref(), None, accept)?;
    let read_only = state.is_effective_read_only();
    let engine = state.engine.for_caller(caller_ring, read_only);
    if wire_fmt == Some(WireFormat::ProtoSchema) {
        engine.check_policy(
            request.resource.name(),
            PolicyVerb::Read,
            caller_ring,
            read_only,
        )?;
        return proto_schema_response(&engine, request.resource.name());
    }
    let resp = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
        eng.for_caller(caller_ring, read_only)
            .execute_wire_query_with_details(
                request.resource,
                request.wire_query,
                request.point_key.as_deref(),
                request.details || request.point_key.is_some(),
            )
    })
    .await?;
    encode_s2_response_wire(&engine, resp, wire_fmt)
}

#[cfg(test)]
mod page_tests {
    use super::*;

    #[tokio::test]
    async fn scalar_count_and_exists_use_unified_wire_format_write() {
        let engine = S2Engine::isolated(Arc::new(s2_engine::FixtureAdapter));
        for (result, answer) in [
            (
                S2Response::ScalarCount {
                    domain: "system.service.inventory".into(),
                    count: 0,
                },
                WireResponse::Count(0),
            ),
            (
                S2Response::ScalarExists {
                    domain: "system.service.inventory".into(),
                    exists: false,
                },
                WireResponse::Exists(false),
            ),
        ] {
            for format in [
                WireFormat::Cbor,
                WireFormat::CborSeq,
                WireFormat::Ndjson,
                WireFormat::Sse,
            ] {
                let response =
                    encode_s2_response_wire(&engine, result.clone(), Some(format)).unwrap();
                assert_eq!(response.headers()[header::CONTENT_TYPE], format.as_mime());
                let bytes = axum::body::to_bytes(response.into_body(), 1024)
                    .await
                    .unwrap();
                let mut expected = Vec::new();
                format.write(&answer, &mut expected).unwrap();
                assert_eq!(bytes.as_ref(), expected);
            }
        }
    }

    #[tokio::test]
    async fn page_formats_preserve_continuation_and_v1_json_envelope() {
        let engine = S2Engine::isolated(Arc::new(s2_engine::FixtureAdapter));
        let page = engine
            .execute_str("system.service.inventory orderby id take 1 page")
            .unwrap();
        let S2Response::QueryPage {
            rows,
            next_cursor,
            has_more,
            ..
        } = &page
        else {
            panic!("expected a page");
        };
        assert!(*has_more && next_cursor.is_some());
        for format in [
            WireFormat::Json,
            WireFormat::Cbor,
            WireFormat::CborSeq,
            WireFormat::Ndjson,
            WireFormat::Sse,
        ] {
            let response = encode_s2_response_wire(&engine, page.clone(), Some(format)).unwrap();
            let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            if format == WireFormat::Json {
                assert_eq!(serde_json::from_slice::<S2Response>(&bytes).unwrap(), page);
            } else {
                let mut expected = Vec::new();
                format
                    .write(
                        &linqr_wire::WireResponse::Page(linqr_wire::WireSeekPage {
                            items: rows.clone(),
                            next_cursor: next_cursor.clone(),
                            has_more: *has_more,
                        }),
                        &mut expected,
                    )
                    .unwrap();
                assert_eq!(bytes.as_ref(), expected);
            }
        }
    }
}
