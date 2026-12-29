use super::watch::streaming_response_with_headers;
use crate::auth::check_pipeline_policy;
use crate::{ApiError, AppState, run_engine_blocking};
use axum::body::{Body, Bytes};
use axum::http::header;
use axum::response::Response;
use futures_util::StreamExt;
use s2_engine::{
    DisplayWatchTarget, MediaPipelineSubscription, PipelineSource, PipelineSpec, S2Engine,
    S2OutputFormat, WatchSpec, WireFormat,
};
use s2_spec::{DisplayCaptureOptions, DisplayCompression, TrustRing};
use std::convert::Infallible;
use std::sync::Arc;

pub(super) fn media_format_from_accept(accept_header: Option<&str>) -> Option<S2OutputFormat> {
    let raw = accept_header?;
    let mut best: Option<(S2OutputFormat, f32)> = None;
    for part in raw.split(',') {
        let mut segments = part.split(';');
        let media = segments.next().unwrap_or("").trim().to_ascii_lowercase();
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
        let fmt = match media.as_str() {
            "video/mp4" => Some(S2OutputFormat::VideoMp4),
            "audio/wav" | "audio/x-wav" => Some(S2OutputFormat::AudioWav),
            "audio/aac" | "audio/mp4" => Some(S2OutputFormat::AudioAac),
            "audio/mpeg" | "audio/mp3" => Some(S2OutputFormat::AudioMp3),
            _ => None,
        };
        if let Some(f) = fmt
            && best.is_none_or(|(_, cur_q)| q > cur_q)
        {
            best = Some((f, q));
        }
    }
    best.map(|(f, _)| f)
}

pub(super) fn build_multipart_display_response(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Result<Response, ApiError> {
    let is_single_file = spec
        .pipeline
        .as_ref()
        .is_some_and(|p| p.single_file_image().is_some() || p.single_file_media_visual().is_some());
    if spec.display.is_none() && !is_single_file {
        return Err(ApiError::bad_request(
            "parse",
            "multipart/x-mixed-replace streaming is only supported for display capture or reactive image file targets",
            "Use GET /api/v1/s2?c=watch%20display.capture%20as%20multipart/x-mixed-replace or GET /api/v1/s2?c=watch%20'file://./pic.ppm'%20as%20mjpeg.",
        ));
    }

    let raw_stream = engine.subscribe_display_raw(spec);
    let byte_stream =
        futures_util::stream::unfold((raw_stream, 0u64), |(mut raw_stream, mut seq)| async move {
            let item = raw_stream.next().await?;
            match item {
                Ok(packet) => {
                    seq += 1;
                    let frame = &packet.frame;
                    let header_block = format!(
                        "--s2-frame\r\n\
                         Content-Type: {}\r\n\
                         Content-Length: {}\r\n\
                         X-S2-Seq: {}\r\n\
                         X-S2-Monitor: {}\r\n\
                         X-S2-Width: {}\r\n\
                         X-S2-Height: {}\r\n\
                         X-S2-Native-Width: {}\r\n\
                         X-S2-Native-Height: {}\r\n\
                         X-S2-Mode: {}\r\n\
                         X-S2-Encoder: {}\r\n\
                         X-S2-Motion: {:.4}\r\n\
                         X-S2-Changed-Pct: {:.2}\r\n\
                         X-S2-Luma: {:.4}\r\n\
                         X-S2-Dominant-Color: {}\r\n\
                         \r\n",
                        frame.mime,
                        packet.raw_bytes.len(),
                        seq,
                        frame.monitor_id,
                        frame.width,
                        frame.height,
                        frame.native_width,
                        frame.native_height,
                        frame.mode,
                        frame.encoder,
                        frame.motion,
                        frame.changed_pct,
                        frame.luma,
                        frame.dominant_color,
                    );
                    let mut chunk =
                        Vec::with_capacity(header_block.len() + packet.raw_bytes.len() + 2);
                    chunk.extend_from_slice(header_block.as_bytes());
                    chunk.extend_from_slice(&packet.raw_bytes);
                    chunk.extend_from_slice(b"\r\n");
                    Some((
                        Ok::<Bytes, Infallible>(Bytes::from(chunk)),
                        (raw_stream, seq),
                    ))
                }
                Err(_) => None,
            }
        });

    Ok(streaming_response_with_headers(
        "multipart/x-mixed-replace; boundary=s2-frame",
        Body::from_stream(byte_stream),
    ))
}

struct MediaPipelineStreamState {
    sub: MediaPipelineSubscription,
    init_pending: Option<Arc<Vec<u8>>>,
    take: Option<usize>,
    emitted: usize,
    deadline: Option<tokio::time::Instant>,
}

async fn stream_media_pipeline_response(
    engine: Arc<S2Engine>,
    pipeline: PipelineSpec,
) -> Result<Response, ApiError> {
    let take = pipeline.take;
    let deadline = pipeline.within.map(|d| tokio::time::Instant::now() + d);
    let sub =
        run_engine_blocking(engine, move |eng| eng.subscribe_media_pipeline(pipeline)).await?;

    let mime = sub.mime;
    let encoder = sub.encoder.clone();
    let init_pending = (!sub.init_segment.is_empty()).then(|| Arc::clone(&sub.init_segment));

    let init_state = MediaPipelineStreamState {
        sub,
        init_pending,
        take,
        emitted: 0,
        deadline,
    };

    let byte_stream = futures_util::stream::unfold(init_state, |mut st| async move {
        if st.sub.rx.closed() {
            return None;
        }
        if let Some(init) = st.init_pending.take() {
            return Some((Ok::<Bytes, Infallible>(Bytes::copy_from_slice(&init)), st));
        }
        loop {
            if st.take.is_some_and(|max| st.emitted >= max) {
                return None;
            }
            if let Some(dl) = st.deadline
                && tokio::time::Instant::now() >= dl
            {
                return None;
            }

            let recv_outcome = if let Some(dl) = st.deadline {
                match tokio::time::timeout_at(dl, st.sub.rx.recv()).await {
                    Ok(res) => res,
                    Err(_) => return None,
                }
            } else {
                st.sub.rx.recv().await
            };

            match recv_outcome {
                Ok(chunk_arc) => match chunk_arc.as_ref() {
                    Ok(chunk) => {
                        if chunk.bytes.is_empty() {
                            continue;
                        }
                        st.emitted += 1;
                        return Some((
                            Ok::<Bytes, Infallible>(Bytes::copy_from_slice(&chunk.bytes)),
                            st,
                        ));
                    }
                    Err(_) => return None,
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => st.sub.report_lag(n),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });

    let mut response = Response::new(Body::from_stream(byte_stream));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, header::HeaderValue::from_static(mime));
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        header::HeaderValue::from_static("no"),
    );
    if let Ok(enc_val) = header::HeaderValue::from_str(&encoder) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-s2-encoder"), enc_val);
    }
    Ok(response)
}

pub(super) async fn dispatch_media_pipeline_response(
    state: &AppState,
    pipeline: PipelineSpec,
    caller_ring: TrustRing,
) -> Result<Response, ApiError> {
    pipeline.validate()?;
    check_pipeline_policy(
        state.engine.as_ref(),
        &pipeline,
        caller_ring,
        state.is_effective_read_only(),
    )?;

    if pipeline.passes.is_empty()
        && pipeline.output == S2OutputFormat::Wire(WireFormat::MultipartMixedReplace)
    {
        if pipeline.single_file_image().is_some() || pipeline.single_file_media_visual().is_some() {
            return build_multipart_display_response(
                Arc::clone(&state.engine),
                WatchSpec::for_pipeline(pipeline),
            );
        }
        if pipeline.sources.len() == 1
            && let PipelineSource::ScreenCapture {
                monitor_key,
                width,
                mode,
                interval,
                motion_filter,
            } = &pipeline.sources[0]
        {
            let mut disp_spec = WatchSpec::for_display(DisplayWatchTarget {
                monitor_key: monitor_key.clone(),
                is_preview: false,
                options: DisplayCaptureOptions {
                    width: *width,
                    mode: *mode,
                    compression: DisplayCompression::Auto,
                },
            });
            disp_spec.interval = *interval;
            disp_spec.take = pipeline.take;
            disp_spec.within = pipeline.within;
            if let Some(mf) = motion_filter {
                disp_spec.wire_query = mf.clone();
            }
            disp_spec.output_format = Some(pipeline.output);
            return build_multipart_display_response(Arc::clone(&state.engine), disp_spec);
        }
    }

    let scoped = state
        .engine
        .for_caller(caller_ring, state.is_effective_read_only());
    stream_media_pipeline_response(Arc::new(scoped), pipeline).await
}
