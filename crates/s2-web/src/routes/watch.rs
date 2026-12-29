use super::media::{
    build_multipart_display_response, dispatch_media_pipeline_response, media_format_from_accept,
};
use super::query::{encode_document, proto_schema_response};
use crate::sse::sse_watch_response;
use crate::{ApiError, AppState};
use axum::body::{Body, Bytes};
use axum::http::header;
use axum::response::Response;
use futures_util::StreamExt;
use linqr_codec::wire::{cbor, protobuf};
use s2_engine::{
    HardwareAccel, PipelineSource, PipelineSpec, S2Engine, S2OutputFormat, WatchSpec, WireFormat,
    default_pipeline_video_interval, s2_codec,
};
use s2_spec::{AudioDirection, TrustRing};
use serde_json::{Value, json};
use std::convert::Infallible;
use std::sync::Arc;

fn watch_codec_entity(spec: &WatchSpec) -> Option<&'static str> {
    if let Some(ref spectrum) = spec.spectrum {
        Some(match spectrum.direction {
            AudioDirection::Playback => "system.audio.playback.spectrum",
            AudioDirection::Recording => "system.audio.recording.spectrum",
        })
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

fn build_event_stream(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
    caller: TrustRing,
    read_only: bool,
    format: WireFormat,
) -> Response {
    if spec.display.is_some() && format == WireFormat::CborSeq {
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
                        Some((
                            Ok::<Bytes, Infallible>(Bytes::from(bytes)),
                            (raw_stream, seq),
                        ))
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

    let events = engine.watch_for_caller(spec, caller, read_only);
    let stream = futures_util::stream::unfold(events, move |mut events| async move {
        let event = events.next().await?.ok()?;
        let bytes = encode_document(&event, format).map(Bytes::from);
        Some((bytes, events))
    });
    streaming_response_with_headers(format.as_mime(), Body::from_stream(stream))
}

fn build_protobuf_watch_response(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
    caller: TrustRing,
    read_only: bool,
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
        let byte_stream =
            futures_util::stream::unfold(raw_stream, move |mut raw_stream| async move {
                loop {
                    let item = raw_stream.next().await?;
                    match item {
                        Ok(packet) => {
                            let scalar_val = match serde_json::to_value(packet.frame.to_scalar()) {
                                Ok(v) => v,
                                Err(_) => continue,
                            };
                            if let Ok(encoded) = protobuf::encode_protobuf_row(schema, &scalar_val)
                            {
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
            let motion_filter = spec
                .wire_query
                .filter
                .as_ref()
                .map(|_| spec.wire_query.clone());
            let interval = if spec.interval == s2_engine::default_display_watch_interval() {
                default_pipeline_video_interval()
            } else {
                spec.interval
            };
            let pipeline = PipelineSpec {
                passes: Vec::new(),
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
        // A format request cannot change the source being authorized.
        // Only an explicit samples resource can create an audio pipeline.
        return Err(ApiError::bad_request(
            "parse",
            "Media output requires a media source",
            "Use watch playback.samples as wav or watch display.capture as mp4.",
        ));
    }

    let resolved_wire = spec
        .output_format
        .and_then(S2OutputFormat::as_wire_format)
        .or_else(|| accept.and_then(WireFormat::from_accept_header));

    match resolved_wire {
        Some(WireFormat::MultipartMixedReplace) => {
            return build_multipart_display_response(
                Arc::new(
                    state
                        .engine
                        .for_caller(caller_ring, state.is_effective_read_only()),
                ),
                spec,
            );
        }
        Some(format @ (WireFormat::CborSeq | WireFormat::Cbor | WireFormat::Ndjson)) => {
            let format = if format == WireFormat::Cbor {
                WireFormat::CborSeq
            } else {
                format
            };
            return Ok(build_event_stream(
                Arc::clone(&state.engine),
                spec,
                caller_ring,
                state.is_effective_read_only(),
                format,
            ));
        }
        Some(WireFormat::Protobuf) => {
            return build_protobuf_watch_response(
                Arc::clone(&state.engine),
                spec,
                caller_ring,
                state.is_effective_read_only(),
            );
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
            return proto_schema_response(
                &state
                    .engine
                    .for_caller(caller_ring, state.is_effective_read_only()),
                entity,
            );
        }
        None | Some(WireFormat::Sse | WireFormat::Json) => {}
    }

    sse_watch_response(state, spec, caller_ring)
}
