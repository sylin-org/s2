use super::media::{
    build_multipart_display_response, dispatch_media_pipeline_response, media_format_from_accept,
};
use super::query::proto_schema_response;
use crate::auth::watch_policy_target;
use crate::sse::sse_watch_response;
use crate::{ApiError, AppState};
use axum::body::{Body, Bytes};
use axum::http::header;
use axum::response::Response;
use futures_util::StreamExt;
use linqr_codec::wire::{cbor, protobuf};
use s2_engine::{
    HardwareAccel, PipelineSource, PipelineSpec, S2Engine, S2OutputFormat, WatchSpec, WireFormat,
    default_pipeline_audio_gain, default_pipeline_video_interval, s2_codec,
};
use s2_spec::{AudioDirection, DisplayCompression, PolicyVerb, TrustRing};
use serde_json::{Value, json};
use std::convert::Infallible;
use std::sync::Arc;

pub(crate) fn build_watch_url(spec: &WatchSpec) -> String {
    let mut parts = Vec::new();
    if let Some(ref pipeline) = spec.pipeline {
        let src_parts: Vec<String> = pipeline
            .sources
            .iter()
            .map(|src| match src {
                PipelineSource::ScreenCapture { monitor_key, .. } => match monitor_key {
                    Some(id) => format!("screen.capture/{id}"),
                    None => "screen.capture".to_owned(),
                },
                PipelineSource::FileImage { path, .. } | PipelineSource::FileMedia { path, .. } => {
                    format!("'{path}'")
                }
                PipelineSource::Audio {
                    device_key,
                    direction,
                    ..
                } => match (device_key, direction) {
                    (Some(id), AudioDirection::Recording) => format!("audio/mic/{id}"),
                    (None, AudioDirection::Recording) => "audio/mic".to_owned(),
                    (Some(id), AudioDirection::Playback) => format!("audio/playback/{id}"),
                    (None, AudioDirection::Playback) => "audio".to_owned(),
                },
            })
            .collect();
        parts.push(src_parts.join(" + "));
    } else if let Some(ref sp) = spec.spectrum {
        let target = match (&sp.device_key, sp.direction) {
            (Some(id), AudioDirection::Playback) => {
                format!("audio.devices.playback/{id}.spectrum")
            }
            (Some(id), AudioDirection::Recording) => {
                format!("audio.devices.recording/{id}.spectrum")
            }
            (None, AudioDirection::Recording) => "audio.devices.recording".into(),
            (None, AudioDirection::Playback) => "audio.spectrum".into(),
        };
        parts.push(target);
        parts.push(format!("bins={}", sp.options.bins));
        parts.push(format!("layout={}", sp.options.layout.as_str()));
        if spec.interval != s2_engine::default_spectrum_interval() {
            parts.push(format!("every {}ms", spec.interval.as_millis()));
        }
    } else if let Some(ref disp) = spec.display {
        let target = match (&disp.monitor_key, disp.is_preview) {
            (Some(id), false) => format!("display.capture/{id}"),
            (Some(id), true) => format!("display.preview/{id}"),
            (None, false) => "display.capture".into(),
            (None, true) => "display.preview".into(),
        };
        parts.push(target);
        if let Some(w) = disp.options.width {
            parts.push(format!("width={w}"));
        }
        parts.push(format!("mode={}", disp.options.mode.as_str()));
        if disp.options.compression != DisplayCompression::Auto {
            parts.push(format!("compression={}", disp.options.compression.as_str()));
        }
        if spec.interval != s2_engine::default_display_watch_interval() {
            parts.push(format!("every {}ms", spec.interval.as_millis()));
        }
    } else if let Some(ref con) = spec.console {
        let target = match &con.vt_key {
            Some(id) => format!("console/{id}"),
            None => "console".into(),
        };
        parts.push(target);
        if spec.interval != s2_engine::default_console_watch_interval() {
            parts.push(format!("every {}ms", spec.interval.as_millis()));
        }
    } else if let Some(ref ns) = spec.namespace {
        parts.push(ns.canonical.clone());
        let default_iv = if ns.canonical == "system.events" {
            s2_engine::default_system_events_interval()
        } else {
            s2_engine::default_watch_interval()
        };
        if spec.interval != default_iv {
            parts.push(format!("every {}ms", spec.interval.as_millis()));
        }
    } else {
        parts.push(spec.domain.name().to_owned());
        if let Some(ref key) = spec.point_key {
            parts.push(key.clone());
        }
        if spec.interval != s2_engine::default_watch_interval() {
            parts.push(format!("every {}ms", spec.interval.as_millis()));
        }
    }

    if let Some(take) = spec.take {
        parts.push(format!("take {take}"));
    }
    if let Some(within) = spec.within {
        parts.push(format!("within {}ms", within.as_millis()));
    }
    if spec.no_initial {
        parts.push("changes_only".into());
    }
    if let Some(fmt) = spec.output_format {
        parts.push(format!("as {}", fmt.as_mime()));
    }
    let cmd = format!("watch {}", parts.join(" "));
    format!("/api/v1/s2?c={}", percent_encode_query_component(&cmd))
}

pub(crate) fn percent_encode_query_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn watch_codec_entity(spec: &WatchSpec) -> Option<&'static str> {
    if spec.spectrum.is_some() {
        Some("audio.spectrum")
    } else if spec.display.is_some() {
        Some("display.capture")
    } else if let Some(ref ns) = spec.namespace {
        ns.codec_entity()
    } else {
        Some(spec.domain.name())
    }
}

pub(super) fn streaming_response_with_headers(content_type: &'static str, body: Body) -> Response {
    let mut response = Response::new(body);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(content_type),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-cache"),
    );
    response.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        header::HeaderValue::from_static("no"),
    );
    response
}

fn build_cbor_seq_watch_response(engine: Arc<S2Engine>, spec: WatchSpec, caller: TrustRing, read_only: bool) -> Response {
    if spec.display.is_some() {
        let raw_stream = Arc::new(engine.for_caller(caller, read_only)).subscribe_display_raw(spec);
        let byte_stream = futures_util::stream::unfold(
            (raw_stream, 0u64),
            |(mut raw_stream, mut seq)| async move {
                let item = raw_stream.next().await?;
                match item {
                    Ok(packet) => {
                        seq += 1;
                        let mut meta = match serde_json::to_value(&packet.frame) {
                            Ok(Value::Object(map)) => map,
                            _ => serde_json::Map::new(),
                        };
                        meta.remove("data_b64");
                        meta.insert("seq".into(), json!(seq));
                        meta.insert("domain".into(), json!("system.display.capture"));
                        meta.insert(
                            "event".into(),
                            json!(if seq == 1 { "snapshot" } else { "changed" }),
                        );
                        let bytes = cbor::encode_cbor_map_with_bytes(
                            &meta,
                            &[("data", packet.raw_bytes.as_slice())],
                        );
                        Some((Ok::<Bytes, Infallible>(Bytes::from(bytes)), (raw_stream, seq)))
                    }
                    Err(_) => None,
                }
            },
        );
        return streaming_response_with_headers(
            WireFormat::CborSeq.as_mime(),
            Body::from_stream(byte_stream),
        );
    }

    let raw_stream = engine.watch_for_caller(spec, caller, read_only);
    let byte_stream = futures_util::stream::unfold(raw_stream, |mut raw_stream| async move {
        let item = raw_stream.next().await?;
        match item {
            Ok(ev) => {
                let val = serde_json::to_value(&ev).unwrap_or(Value::Null);
                let bytes = cbor::encode_cbor_seq_item(&val);
                Some((Ok::<Bytes, Infallible>(Bytes::from(bytes)), raw_stream))
            }
            Err(_) => None,
        }
    });

    streaming_response_with_headers(WireFormat::CborSeq.as_mime(), Body::from_stream(byte_stream))
}

fn build_protobuf_watch_response(
    engine: Arc<S2Engine>,
    spec: WatchSpec, caller: TrustRing, read_only: bool,
) -> Result<Response, ApiError> {
    let Some(schema) = watch_codec_entity(&spec).and_then(|e| s2_codec().codec().schema(e)) else {
        let entity_label = spec
            .namespace
            .as_ref()
            .map_or(spec.domain.name(), |ns| ns.canonical.as_str());
        return Err(ApiError::bad_request(
            "parse",
            format!("protobuf streaming is not supported for `{entity_label}`"),
            "Inspect registered protobuf entities via GET /api/v1/codec.",
        ));
    };

    if spec.display.is_some() {
        let raw_stream = Arc::new(engine.for_caller(caller, read_only)).subscribe_display_raw(spec);
        let byte_stream = futures_util::stream::unfold(raw_stream, move |mut raw_stream| async move {
            loop {
                let item = raw_stream.next().await?;
                match item {
                    Ok(packet) => {
                        let scalar_val = match serde_json::to_value(packet.frame.to_scalar()) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        if let Ok(encoded) = protobuf::encode_protobuf_row(schema, &scalar_val) {
                            let framed = protobuf::encode_protobuf_delimited(&encoded);
                            return Some((
                                Ok::<Bytes, Infallible>(Bytes::from(framed)),
                                raw_stream,
                            ));
                        }
                    }
                    Err(_) => return None,
                }
            }
        });
        return Ok(streaming_response_with_headers(
            WireFormat::Protobuf.as_mime(),
            Body::from_stream(byte_stream),
        ));
    }

    let raw_stream = engine.watch_for_caller(spec, caller, read_only);
    let byte_stream = futures_util::stream::unfold(raw_stream, move |mut raw_stream| async move {
        loop {
            let item = raw_stream.next().await?;
            match item {
                Ok(ev) => {
                    if let Ok(encoded) = protobuf::encode_protobuf_row(schema, &ev.row) {
                        let framed = protobuf::encode_protobuf_delimited(&encoded);
                        return Some((Ok::<Bytes, Infallible>(Bytes::from(framed)), raw_stream));
                    }
                }
                Err(_) => return None,
            }
        }
    });

    Ok(streaming_response_with_headers(
        WireFormat::Protobuf.as_mime(),
        Body::from_stream(byte_stream),
    ))
}

fn build_ndjson_watch_response(engine: Arc<S2Engine>, spec: WatchSpec, caller: TrustRing, read_only: bool) -> Response {
    let raw_stream = engine.watch_for_caller(spec, caller, read_only);
    let byte_stream = futures_util::stream::unfold(raw_stream, |mut raw_stream| async move {
        let item = raw_stream.next().await?;
        match item {
            Ok(ev) => {
                let mut line = serde_json::to_vec(&ev).unwrap_or_else(|_| b"{}".to_vec());
                line.push(b'\n');
                Some((Ok::<Bytes, Infallible>(Bytes::from(line)), raw_stream))
            }
            Err(_) => None,
        }
    });
    streaming_response_with_headers(WireFormat::Ndjson.as_mime(), Body::from_stream(byte_stream))
}

pub(super) async fn dispatch_watch_spec_response(
    state: &AppState,
    mut spec: WatchSpec,
    caller_ring: TrustRing,
    accept: Option<&str>,
) -> Result<Response, ApiError> {
    if let Some(mut pipeline) = spec.pipeline.take() {
        if pipeline.take.is_none() {
            pipeline.take = spec.take;
        }
        if pipeline.within.is_none() {
            pipeline.within = spec.within;
        }
        return dispatch_media_pipeline_response(state, pipeline, caller_ring).await;
    }

    let requested_media = spec
        .output_format
        .filter(|f| f.is_media_stream())
        .or_else(|| media_format_from_accept(accept));
    if let Some(media_fmt) = requested_media {
        if let Some(disp) = spec.display.take() {
            let motion_filter = spec.wire_query.filter.as_ref().map(|_| spec.wire_query.clone());
            let interval = if spec.interval == s2_engine::default_display_watch_interval() {
                default_pipeline_video_interval()
            } else {
                spec.interval
            };
            let pipeline = PipelineSpec {
                sources: vec![PipelineSource::ScreenCapture {
                    monitor_key: disp.monitor_key,
                    width: disp.options.width,
                    mode: disp.options.mode,
                    interval,
                    motion_filter,
                }],
                output: media_fmt,
                take: spec.take,
                within: spec.within,
                hw: HardwareAccel::Auto,
                bitrate_kbps: None,
            };
            return dispatch_media_pipeline_response(state, pipeline, caller_ring).await;
        }
        if let Some(ref ns) = spec.namespace
            && matches!(
                ns.canonical.as_str(),
                "system.audio"
                    | "system.audio.devices"
                    | "system.audio.devices.playback"
                    | "system.audio.devices.recording"
            )
        {
            let direction = if ns.canonical.ends_with(".recording") {
                AudioDirection::Recording
            } else {
                AudioDirection::Playback
            };
            let pipeline = PipelineSpec {
                sources: vec![PipelineSource::Audio {
                    device_key: None,
                    direction,
                    gain: default_pipeline_audio_gain(),
                    channels: None,
                }],
                output: media_fmt,
                take: spec.take,
                within: spec.within,
                hw: HardwareAccel::Auto,
                bitrate_kbps: None,
            };
            return dispatch_media_pipeline_response(state, pipeline, caller_ring).await;
        }
    }

    // Enforce Stream capability policy BEFORE opening ANY stream (SSE, Multipart, CBOR-Seq, or Protobuf).
    let policy_target = watch_policy_target(&spec);
    state.engine.check_policy(
        &policy_target,
        PolicyVerb::Stream,
        caller_ring,
        state.is_effective_read_only(),
    )?;

    let resolved_wire = spec
        .output_format
        .and_then(S2OutputFormat::as_wire_format)
        .or_else(|| accept.and_then(WireFormat::from_accept_header));

    match resolved_wire {
        Some(WireFormat::MultipartMixedReplace) => {
            return build_multipart_display_response(Arc::new(state.engine.for_caller(caller_ring, state.is_effective_read_only())), spec);
        }
        Some(WireFormat::CborSeq | WireFormat::Cbor) => {
            return Ok(build_cbor_seq_watch_response(Arc::clone(&state.engine), spec, caller_ring, state.is_effective_read_only()));
        }
        Some(WireFormat::Protobuf) => {
            return build_protobuf_watch_response(Arc::clone(&state.engine), spec, caller_ring, state.is_effective_read_only());
        }
        Some(WireFormat::Ndjson) => {
            return Ok(build_ndjson_watch_response(Arc::clone(&state.engine), spec, caller_ring, state.is_effective_read_only()));
        }
        Some(WireFormat::ProtoSchema) => {
            let Some(entity) = watch_codec_entity(&spec) else {
                let target = spec
                    .namespace
                    .as_ref()
                    .map_or(spec.domain.name(), |ns| ns.canonical.as_str());
                return Err(ApiError::bad_request(
                    "parse",
                    format!("proto3 schema is not available for `{target}`"),
                    "Inspect registered protobuf entities via GET /api/v1/codec.",
                ));
            };
            return proto_schema_response(state.engine.as_ref(), entity);
        }
        None | Some(WireFormat::Sse | WireFormat::Json) => {}
    }

    sse_watch_response(state, spec, caller_ring)
}
