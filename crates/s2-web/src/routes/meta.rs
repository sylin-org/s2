use crate::auth::{MaybeConnectInfo, resolve_caller_ring_and_validate};
use crate::{ApiError, AppState, ErrorBody, run_engine_blocking};
use axum::Json;
use axum::extract::{Path, State, rejection::JsonRejection};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use s2_engine::{ActiveTapSummary, CodecDescriptor, HotCodecStats, S2Error};
use s2_spec::{
    CanonicalDomain, CapabilityPolicy, NamespacePath, NamespaceRule, PolicyDenial, PolicyPosture,
    PolicyVerb, TrustRing,
};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

pub(crate) fn all_canonical_domain_names() -> Vec<&'static str> {
    CanonicalDomain::ALL.iter().map(|d| d.name()).collect()
}

pub(super) fn parse_domain_or_404(raw: &str) -> Result<CanonicalDomain, ApiError> {
    CanonicalDomain::parse(raw).ok_or_else(|| {
        ApiError::from_s2(S2Error::UnknownDomain {
            requested: raw.to_owned(),
        })
    })
}

pub(crate) fn endpoint_map() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        (
            "GET /",
            "Content-negotiated root: JSON discovery manifest (default) or interactive dark-mode HTML Console (Accept: text/html)",
        ),
        (
            "GET /api/v1/s2?c=<cmd>",
            "Unified single-flow S² read/query/dry-run/stream gateway (also accepts ?cmd=, ?as=, ?wire=, ?format=, ?mime=): executes any read-only S² command (help, describe, ask, this, card, doctor, setup, capabilities, explain, lan/fleet, suitable, domain/namespace queries, packages, update, raw image/console blobs) and streams `watch ...` commands directly (SSE, multipart/x-mixed-replace, fMP4, WAV/AAC/MP3, NDJSON, CBOR-Seq, Protobuf); rejects live mutations with 405 Method Not Allowed (CSRF-safe)",
        ),
        (
            "POST /api/v1/s2",
            "Unified single-flow S² executor accepting JSON {\"c\": \"...\"} (or {\"cmd\": \"...\"}, optional \"dry_run\": bool, \"as\"/\"format\": \"...\") OR structured VersionedWireQuery {\"version\": 1, \"domain\": \"...\", \"wire_query\": {...}} for local & fleet reads, queries, --dry-run plans, and live mutations (enforces 4-ring trust policy, runtime safety lock, and --read-only clamp)",
        ),
        (
            "GET /api/v1/policy",
            "Inspect active 4-ring capability trust policy, read-only clamp status, runtime safety lock, caller trust ring, and policy file path",
        ),
        (
            "PUT /api/v1/policy",
            "Update capability trust policy posture, runtime safety lock, or per-namespace overrides (strictly loopback Local callers only; persists to ~/.s2/policy.json)",
        ),
        (
            "GET /api/v1/tile/{target}",
            "Read-only Fleet Control Plane Wall tile for `this` or a discovered LAN peer (resolves pixel preview, text-mode console, or honest telemetry fallback; Cache-Control: no-store; enforces caller trust ring and zero-downgrade verified transport)",
        ),
        (
            "GET /api/v1/koi",
            "Opportunistic horizontal Koi space summary (space name, verified & uninstrumented peers, local MeshHttps routes)",
        ),
        (
            "GET /api/v1/codec",
            "Cold hot-codec manifest: registered LinqR entities, clauses, hot cache hit/miss stats, display encoders, media codecs, and active taps",
        ),
        (
            "GET /api/v1/proto/{entity}",
            "Zero-protoc generated syntax=\"proto3\" schema (text/x-protobuf; package s2.v1) for any registered S² entity (including `events` for SystemEventRecord)",
        ),
        (
            "POST /mcp",
            "Streamable HTTP JSON-RPC 2.0 MCP endpoint exposing the 2-tool surface (s2_discover, s2_exec; enforces 4-ring policy, runtime lock, and --read-only clamp)",
        ),
    ])
}

#[derive(Debug, Serialize)]
struct DescribeCodecResponse {
    descriptor: CodecDescriptor,
    stats: HotCodecStats,
    display_encoders: Vec<String>,
    media_codecs: Vec<String>,
    active_taps: ActiveTapSummary,
}

pub(crate) async fn describe_codec_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let ring = resolve_caller_ring_and_validate(&state.engine, connect_info, &headers, false).await?;
    let engine = state.engine.for_caller(ring, state.is_effective_read_only());
    Ok(Json(DescribeCodecResponse {
        descriptor: engine.permitted_codec_descriptor(),
        stats: state.engine.codec_stats(),
        display_encoders: state.engine.adapter().display_encoders(),
        media_codecs: state.engine.media_codecs(),
        active_taps: state.engine.active_tap_summary(),
    }))
}

pub(crate) async fn describe_proto_handler(
    State(state): State<AppState>,
    Path(raw_entity): Path<String>,
) -> Result<Response, ApiError> {
    let entity = raw_entity.trim().trim_start_matches('/');
    match state.engine.proto_schema(entity) {
        Ok(proto) => Ok((
            [(header::CONTENT_TYPE, "text/x-protobuf; charset=utf-8")],
            proto,
        )
            .into_response()),
        Err(_) => {
            let entities: Vec<String> = state
                .engine
                .codec_descriptor()
                .entities
                .into_iter()
                .map(|e| e.name)
                .collect();
            let hint = format!(
                "Registered entities: {}. Inspect GET /api/v1/codec for aliases and schemas.",
                entities.join(", ")
            );
            let mut body = ErrorBody::simple(
                "unknown_entity",
                format!("unknown proto3 entity `{entity}`"),
                hint,
            );
            body.available_entities = Some(entities);
            Err(ApiError::new(StatusCode::NOT_FOUND, body))
        }
    }
}

pub(crate) async fn koi_handler(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let summary = run_engine_blocking(state.engine, |eng| Ok(eng.koi_space_summary())).await?;
    Ok(Json(summary))
}

#[derive(Debug, Serialize)]
struct PolicyResponse {
    policy: CapabilityPolicy,
    read_only_clamp: bool,
    locked: bool,
    effective_read_only: bool,
    caller_ring: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
}

fn policy_path_string() -> Option<String> {
    CapabilityPolicy::default_policy_path().map(|p| p.to_string_lossy().into_owned())
}

fn persist_policy_best_effort(policy: &CapabilityPolicy) -> Option<String> {
    #[cfg(test)]
    {
        let _ = policy;
        None
    }
    #[cfg(not(test))]
    {
        if std::env::var_os("S2_NO_PERSIST_POLICY").is_some() {
            return None;
        }
        policy.save_default().err()
    }
}

fn apply_policy_verb_field(
    obj: &serde_json::Map<String, Value>,
    field: &str,
    verb: PolicyVerb,
    rule: &mut NamespaceRule,
) -> Result<(), ApiError> {
    let Some(val) = obj.get(field) else {
        return Ok(());
    };
    match val {
        Value::Null => {
            rule.set_verb(verb, None);
            Ok(())
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("default")
                || trimmed.eq_ignore_ascii_case("inherit")
                || trimmed.eq_ignore_ascii_case("reset")
            {
                rule.set_verb(verb, None);
                return Ok(());
            }
            let ring = TrustRing::parse_str(trimmed).ok_or_else(|| {
                ApiError::bad_request(
                    "parse",
                    format!("invalid trust ring `{trimmed}` for `{field}`"),
                    "Supported trust rings: `off`, `local`, `mesh`, `lan`, or `default` (to clear override).",
                )
            })?;
            rule.set_verb(verb, Some(ring));
            Ok(())
        }
        _ => Err(ApiError::bad_request(
            "parse",
            format!("`{field}` must be a string trust ring or null"),
            "Supported trust rings: `off`, `local`, `mesh`, `lan`, or `default`.",
        )),
    }
}

pub(crate) async fn policy_get_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let caller_ring =
        resolve_caller_ring_and_validate(&state.engine, connect_info, &headers, false).await?;
    let locked = state.is_locked();
    Ok(Json(PolicyResponse {
        policy: state.engine.policy(),
        read_only_clamp: state.opts.read_only,
        locked,
        effective_read_only: state.opts.read_only || locked,
        caller_ring: caller_ring.as_str(),
        policy_path: (caller_ring == TrustRing::Local)
            .then(policy_path_string)
            .flatten(),
        warning: None,
    }))
}

pub(crate) async fn policy_put_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let caller_ring =
        resolve_caller_ring_and_validate(&state.engine, connect_info, &headers, true).await?;
    if caller_ring != TrustRing::Local {
        return Err(ApiError::policy_denied(PolicyDenial {
            namespace: "system.policy".into(),
            verb: PolicyVerb::Write.as_str().into(),
            required_ring: TrustRing::Local.as_str().into(),
            caller_ring: caller_ring.as_str().into(),
            message: format!(
                "caller in `{}` ring is not permitted to modify host capability policy (local loopback only)",
                caller_ring.as_str()
            ),
            hint: "Modify capability policy from localhost/127.0.0.1 (local console or CLI)."
                .into(),
        }));
    }

    let Json(val) = payload.map_err(|rej| {
        ApiError::from_json_rejection(
            rej,
            "Send JSON {\"posture\": \"trusted_mesh\"}, {\"namespace\": \"system.audio.spectrum\", \"stream\": \"lan\"}, or {\"policy\": {...}}.",
        )
    })?;
    let Some(obj) = val.as_object() else {
        return Err(ApiError::bad_request(
            "parse",
            "PUT /api/v1/policy expects a JSON object",
            "Send {\"posture\": ...}, {\"namespace\": ..., \"stream\": ...}, or {\"policy\": {...}}.",
        ));
    };

    let mut next = state.engine.policy();
    let mut touched = false;
    let mut policy_changed = false;
    let mut want_locked_opt: Option<bool> = None;

    if let Some(locked_val) = obj.get("locked") {
        let Some(want_locked) = locked_val.as_bool() else {
            return Err(ApiError::bad_request(
                "parse",
                "`locked` must be a boolean",
                "Example: {\"locked\": true} or {\"locked\": false}.",
            ));
        };
        if state.opts.read_only && !want_locked {
            return Err(ApiError::read_only());
        }
        want_locked_opt = Some(want_locked);
        touched = true;
    }

    if let Some(full_policy_val) = obj.get("policy") {
        let parsed: CapabilityPolicy =
            serde_json::from_value(full_policy_val.clone()).map_err(|e| {
                ApiError::bad_request(
                    "parse",
                    format!("invalid `policy` payload: {e}"),
                    "Inspect the expected schema via GET /api/v1/policy.",
                )
            })?;
        next = parsed;
        touched = true;
        policy_changed = true;
    }

    if let Some(posture_val) = obj.get("posture") {
        let Some(posture_str) = posture_val.as_str() else {
            return Err(ApiError::bad_request(
                "parse",
                "`posture` must be a string",
                "Supported postures: `local_only`, `trusted_mesh`, `trusted_mesh_ops`, `open_lan_read`.",
            ));
        };
        let posture = PolicyPosture::parse_str(posture_str).ok_or_else(|| {
            ApiError::bad_request(
                "parse",
                format!("unknown policy posture `{posture_str}`"),
                "Supported postures: `local_only`, `trusted_mesh`, `trusted_mesh_ops`, `open_lan_read`.",
            )
        })?;
        let preset = CapabilityPolicy::for_posture(posture);
        next.posture = preset.posture;
        next.defaults = preset.defaults;
        if obj
            .get("reset_overrides")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            next.overrides = preset.overrides;
        }
        touched = true;
        policy_changed = true;
    }

    if let Some(defaults_val) = obj.get("defaults") {
        let Some(defaults_obj) = defaults_val.as_object() else {
            return Err(ApiError::bad_request(
                "parse",
                "`defaults` must be a JSON object",
                "Example: {\"defaults\": {\"read\": \"mesh\", \"stream\": \"mesh\"}}.",
            ));
        };
        apply_policy_verb_field(defaults_obj, "read", PolicyVerb::Read, &mut next.defaults)?;
        apply_policy_verb_field(
            defaults_obj,
            "stream",
            PolicyVerb::Stream,
            &mut next.defaults,
        )?;
        apply_policy_verb_field(defaults_obj, "write", PolicyVerb::Write, &mut next.defaults)?;
        apply_policy_verb_field(defaults_obj, "run", PolicyVerb::Run, &mut next.defaults)?;
        touched = true;
        policy_changed = true;
    }

    if let Some(ns_val) = obj.get("namespace") {
        let Some(raw_ns) = ns_val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(ApiError::bad_request(
                "parse",
                "`namespace` must be a non-empty string",
                "Example: {\"namespace\": \"system.audio.spectrum\", \"stream\": \"lan\"}.",
            ));
        };
        let canonical_ns = NamespacePath::parse(raw_ns)
            .map(|p| p.canonical)
            .unwrap_or_else(|_| raw_ns.to_ascii_lowercase());
        let mut rule = next
            .overrides
            .get(&canonical_ns)
            .cloned()
            .unwrap_or_default();
        apply_policy_verb_field(obj, "read", PolicyVerb::Read, &mut rule)?;
        apply_policy_verb_field(obj, "stream", PolicyVerb::Stream, &mut rule)?;
        apply_policy_verb_field(obj, "write", PolicyVerb::Write, &mut rule)?;
        apply_policy_verb_field(obj, "run", PolicyVerb::Run, &mut rule)?;
        if rule == NamespaceRule::default() {
            next.overrides.remove(&canonical_ns);
        } else {
            next.overrides.insert(canonical_ns, rule);
        }
        touched = true;
        policy_changed = true;
    }

    if !touched {
        return Err(ApiError::bad_request(
            "parse",
            "PUT /api/v1/policy requires at least one of `locked`, `posture`, `namespace`, `defaults`, or `policy`",
            "Example: {\"locked\": true}, {\"posture\": \"trusted_mesh\"}, or {\"namespace\": \"system.audio.spectrum\", \"stream\": \"lan\"}.",
        ));
    }

    if let Some(want_locked) = want_locked_opt {
        state.locked.store(want_locked, Ordering::Release);
    }

    let warning = if policy_changed {
        state.engine.set_policy(next.clone());
        persist_policy_best_effort(&next)
    } else {
        None
    };

    let locked = state.is_locked();
    Ok(Json(PolicyResponse {
        policy: next,
        read_only_clamp: state.opts.read_only,
        locked,
        effective_read_only: state.opts.read_only || locked,
        caller_ring: caller_ring.as_str(),
        policy_path: policy_path_string(),
        warning,
    }))
}
