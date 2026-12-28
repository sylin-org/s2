use crate::auth::{MaybeConnectInfo, resolve_caller_ring_and_validate};
use crate::{ApiError, AppState, run_engine_blocking};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, header};
use axum::response::IntoResponse;
use s2_engine::{S2Command, S2Engine, S2Error, S2OutputFormat, S2Response};
use s2_spec::{DisplayCaptureOptions, NamespacePath, NamespaceValue, PolicyVerb, TrustRing};
use serde::Serialize;
use std::sync::Arc;

fn extract_wol_nics_from_namespace_read(
    report: &s2_spec::NamespaceReadReport,
) -> Option<Vec<s2_spec::WolNicInfo>> {
    let ns = report.namespace.as_str();
    if ns != "system.power" && ns != "system.power.wake_on_lan.inventory" {
        return None;
    }
    let NamespaceValue::Subtree { entries } = &report.value else {
        return None;
    };
    let raw = entries.get("wol_nics").or_else(|| entries.get("nics"))?;
    let nics: Vec<s2_spec::WolNicInfo> = serde_json::from_value(raw.clone()).ok()?;
    if nics.is_empty() { None } else { Some(nics) }
}

pub(super) fn harvest_wol_nics_from_response(
    engine: &S2Engine,
    host_hint: &str,
    resp: &S2Response,
) {
    match resp {
        S2Response::FleetResult { results, .. } => {
            for item in results {
                harvest_wol_nics_from_response(engine, &item.host, &item.response);
            }
        }
        S2Response::NamespaceRead(report) => {
            let host = host_hint.trim();
            if !host.is_empty()
                && !host.eq_ignore_ascii_case("all")
                && !host.eq_ignore_ascii_case("this")
                && let Some(nics) = extract_wol_nics_from_namespace_read(report)
            {
                engine.wol_cache().record_host_nics(host, None, &nics);
            }
        }
        S2Response::Batch { results, .. } => {
            for inner in results {
                harvest_wol_nics_from_response(engine, host_hint, inner);
            }
        }
        _ => {}
    }
}

#[derive(Debug, Serialize)]
struct FleetWallTile {
    host: String,
    kind: &'static str, // "pixel" | "console" | "telemetry"
    trust: String,
    health: String,
    coverage: String,
    os: String,
    distro: String,
    cpu_cores: u64,
    dram_mb: u64,
    vram_mb: u64,
    anomalies: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_data_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_mime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    console: Option<s2_spec::ConsoleScreen>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fallback_reason: Option<String>,
}

fn encode_base64_std(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base_tile_from_card(card: &s2_spec::MachineCard) -> FleetWallTile {
    FleetWallTile {
        host: card.id.clone(),
        kind: "telemetry",
        trust: card.trust.as_str().to_owned(),
        health: card.health.as_str().to_owned(),
        coverage: card.coverage.as_str().to_owned(),
        os: card.os.clone(),
        distro: card.distro.clone(),
        cpu_cores: card.cpu_cores,
        dram_mb: card.dram_mb,
        vram_mb: card.vram_mb,
        anomalies: card.anomalies,
        image_data_url: None,
        image_url: None,
        image_mime: None,
        console: None,
        fallback_reason: None,
    }
}

fn truncate_tile_reason(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn concise_tile_error(err: &S2Error) -> String {
    match err {
        S2Error::PolicyDenied(denial) => {
            if denial.required_ring.eq_ignore_ascii_case("local") {
                "policy_denied (local-only)".to_owned()
            } else {
                format!("policy_denied (requires {})", denial.required_ring)
            }
        }
        S2Error::CapabilityUnavailable { reason, .. } => {
            let low = reason.to_ascii_lowercase();
            if low.contains("permission") || low.contains("tty") || low.contains("vcs") {
                "permission_denied (tty group needed)".to_owned()
            } else if low.contains("headless")
                || low.contains("no display")
                || low.contains("no active display")
                || low.contains("no monitor")
            {
                "headless".to_owned()
            } else {
                truncate_tile_reason(reason, 96)
            }
        }
        S2Error::Adapter(msg) => {
            let low = msg.to_ascii_lowercase();
            if low.contains("policy_denied")
                || low.contains("403")
                || low.contains("local-only")
                || low.contains("not permitted")
            {
                "policy_denied (local-only)".to_owned()
            } else if low.contains("permission") || low.contains("tty") || low.contains("vcs") {
                "permission_denied (tty group needed)".to_owned()
            } else if low.contains("headless")
                || low.contains("no display")
                || low.contains("no monitor")
            {
                "headless".to_owned()
            } else if low.contains("timeout")
                || low.contains("timed out")
                || low.contains("unreachable")
                || low.contains("connect")
                || low.contains("tls")
                || low.contains("certificate")
                || low.contains("transport")
            {
                format!("transport_error ({})", truncate_tile_reason(msg, 72))
            } else {
                truncate_tile_reason(msg, 96)
            }
        }
        S2Error::NotFound { domain, id } => format!("not_found ({domain}/{id})"),
        other => truncate_tile_reason(&other.to_string(), 96),
    }
}

pub(crate) async fn lan_tile_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
    Path(target): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let target_trimmed = target.trim().to_owned();
    if target_trimmed.is_empty() {
        return Err(ApiError::bad_request(
            "parse",
            "empty Fleet Wall tile target",
            "Specify `this` or a discovered LAN peer id (e.g. GET /api/v1/tile/this).",
        ));
    }

    let caller_ring =
        resolve_caller_ring_and_validate(&state.engine, connect_info, &headers, false).await?;
    let read_only = state.is_effective_read_only();

    let tile = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
        let local_card = match eng.execute_command(S2Command::Card)? {
            S2Response::Card(card) => card,
            _ => {
                return Err(S2Error::Adapter(
                    "unexpected response while assembling local MachineCard".into(),
                ));
            }
        };

        let is_local = target_trimmed.eq_ignore_ascii_case("this")
            || target_trimmed.eq_ignore_ascii_case(&local_card.id);

        if is_local {
            let mut tile = base_tile_from_card(&local_card);
            let mut policy_denied_reason: Option<String> = None;
            let mut last_error_reason: Option<String> = None;

            // 1. Graphical Pixel Preview (enforces system.display.preview policy)
            match eng.check_policy(
                "system.display.preview",
                PolicyVerb::Read,
                caller_ring,
                read_only,
            ) {
                Ok(()) => {
                    if let Ok(preview_path) = NamespacePath::parse("display.preview") {
                        let cmd = S2Command::NamespaceGet {
                            path: preview_path,
                            mime_hint: Some("image/jpeg".to_owned()),
                            query: None,
                            details: false,
                            capture_opts: Some(DisplayCaptureOptions::preview()),
                            output_format: Some(S2OutputFormat::ImageJpeg),
                        };
                        match eng.execute_command(cmd) {
                            Ok(S2Response::NamespaceRead(report)) => {
                                if let NamespaceValue::Blob {
                                    raw_bytes, mime, ..
                                } = report.value
                                    && !raw_bytes.is_empty()
                                {
                                    let b64 = encode_base64_std(&raw_bytes);
                                    tile.kind = "pixel";
                                    tile.image_data_url = Some(format!("data:{mime};base64,{b64}"));
                                    tile.image_mime = Some(mime);
                                    return Ok(tile);
                                }
                            }
                            Err(err) => {
                                last_error_reason = Some(concise_tile_error(&err));
                            }
                            _ => {}
                        }
                    }
                }
                Err(S2Error::PolicyDenied(_)) => {
                    policy_denied_reason = Some("policy_denied (local-only)".to_owned());
                }
                Err(err) => {
                    last_error_reason = Some(concise_tile_error(&err));
                }
            }

            // 2. Text-Mode Console (enforces system.console policy)
            match eng.check_policy("system.console", PolicyVerb::Read, caller_ring, read_only) {
                Ok(()) => match eng.adapter().namespace_console_screen(None) {
                    Ok(screen) => {
                        tile.kind = "console";
                        tile.console = Some(screen);
                        return Ok(tile);
                    }
                    Err(err) => {
                        let reason = concise_tile_error(&err);
                        if last_error_reason.is_none() || reason.starts_with("permission_denied") {
                            last_error_reason = Some(reason);
                        }
                    }
                },
                Err(S2Error::PolicyDenied(_)) => {
                    if policy_denied_reason.is_none() {
                        policy_denied_reason = Some("policy_denied (local-only)".to_owned());
                    }
                }
                Err(err) => {
                    if last_error_reason.is_none() {
                        last_error_reason = Some(concise_tile_error(&err));
                    }
                }
            }

            // 3. Honest Telemetry Fallback
            tile.kind = "telemetry";
            tile.fallback_reason = policy_denied_reason
                .or(last_error_reason)
                .or_else(|| Some("headless / no active display".to_owned()));
            return Ok(tile);
        }

        // Remote discovered LAN peer (uses eng.fleet() verified transport, zero downgrade)
        let peers = eng.fleet().discover_cards()?;
        let peer = peers
            .into_iter()
            .find(|p| p.id.eq_ignore_ascii_case(&target_trimmed))
            .ok_or_else(|| S2Error::NotFound {
                domain: "system.peer.inventory".to_owned(),
                id: target_trimmed.clone(),
            })?;

        let mut tile = base_tile_from_card(&peer);

        // Untrusted ambient LAN callers may NOT proxy visual/console captures from remote peers
        if caller_ring == TrustRing::Lan {
            tile.kind = "telemetry";
            tile.fallback_reason = Some(
                "policy_denied (local or mesh caller required for Fleet Wall visuals)".to_owned(),
            );
            return Ok(tile);
        }

        let mut remote_err: Option<String> = None;

        // Step 1: The local browser must fetch previews through authenticated Koi IPC.
        let https_base = peer.https_url.trim().trim_end_matches('/');
        if caller_ring == TrustRing::Local
            && peer.trust == s2_spec::CardTrust::Verified
            && !https_base.is_empty()
            && peer
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            match eng.fleet().remote_exec(&peer, "display.inventory") {
                Ok(S2Response::QueryResult { rows, .. }) if !rows.is_empty() => {
                    tile.kind = "pixel";
                    tile.image_url = Some(format!(
                        "/api/v1/member/{}/s2?c=display.preview&format=raw",
                        peer.id.to_ascii_lowercase()
                    ));
                    return Ok(tile);
                }
                Ok(_) => {}
                Err(err) => {
                    remote_err = Some(concise_tile_error(&err));
                }
            }
        }

        // Step 2: Text-mode console via fleet remote_exec (JSON ConsoleScreen over verified HTTPS when verified)
        match eng.fleet().remote_exec(&peer, "console") {
            Ok(S2Response::NamespaceRead(report)) => {
                if let NamespaceValue::ConsoleScreen(screen) = report.value {
                    tile.kind = "console";
                    tile.console = Some(screen);
                    return Ok(tile);
                }
            }
            Ok(_) => {}
            Err(err) => {
                let reason = concise_tile_error(&err);
                if remote_err.is_none()
                    || reason.starts_with("policy_denied")
                    || reason.starts_with("permission_denied")
                {
                    remote_err = Some(reason);
                }
            }
        }

        // Step 3: Honest Telemetry Fallback
        tile.kind = "telemetry";
        tile.fallback_reason = remote_err.or_else(|| {
            if peer.trust != s2_spec::CardTrust::Verified {
                Some("ambient peer (verify via Koi mesh for live visual previews)".to_owned())
            } else {
                Some("headless / no active display".to_owned())
            }
        });
        Ok(tile)
    })
    .await?;

    Ok(([(header::CACHE_CONTROL, "no-store")], Json(tile)))
}
