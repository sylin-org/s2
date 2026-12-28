use crate::{ApiError, AppState};
use axum::http::header;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use s2_engine::WatchSpec;
use s2_spec::{StreamEventKind, TrustRing};
use std::convert::Infallible;
use std::time::Duration;

fn stream_event_kind_str(kind: StreamEventKind) -> &'static str {
    match kind {
        StreamEventKind::snapshot => "snapshot",
        StreamEventKind::added => "added",
        StreamEventKind::changed => "changed",
        StreamEventKind::removed => "removed",
        StreamEventKind::heartbeat => "heartbeat",
    }
}

pub(super) fn sse_watch_response(
    state: &AppState,
    spec: WatchSpec,
    caller_ring: TrustRing,
) -> Result<Response, ApiError> {
    if spec.console.is_some() {
        let diff_stream = state.engine.watch_console(spec);
        let sse_stream = diff_stream
            .map(|item| -> Result<Event, Infallible> {
                match item {
                    Ok(diff) => {
                        let data = serde_json::to_string(&diff).unwrap_or_else(|_| "{}".into());
                        Ok(Event::default()
                            .event("console_diff")
                            .id(diff.seq.to_string())
                            .data(data))
                    }
                    Err(err) => {
                        let api_err = ApiError::from_s2(err);
                        let data =
                            serde_json::to_string(&api_err.body).unwrap_or_else(|_| "{}".into());
                        Ok(Event::default().event("s2_error").data(data))
                    }
                }
            })
            .chain(futures_util::stream::once(async {
                Ok(Event::default()
                    .event("done")
                    .data(r#"{"reason":"complete"}"#))
            }));

        let mut response = Sse::new(sse_stream)
            .keep_alive(
                KeepAlive::new()
                    .interval(Duration::from_secs(15))
                    .text("keep-alive"),
            )
            .into_response();
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-cache"),
        );
        response.headers_mut().insert(
            header::HeaderName::from_static("x-accel-buffering"),
            header::HeaderValue::from_static("no"),
        );
        return Ok(response);
    }

    let raw_stream =
        state
            .engine
            .watch_for_caller(spec, caller_ring, state.is_effective_read_only());
    let sse_stream = raw_stream
        .map(|item| -> Result<Event, Infallible> {
            match item {
                Ok(ev) => {
                    let kind = stream_event_kind_str(ev.event);
                    let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
                    Ok(Event::default()
                        .event(kind)
                        .id(ev.seq.to_string())
                        .data(data))
                }
                Err(err) => {
                    let api_err = ApiError::from_s2(err);
                    let data = serde_json::to_string(&api_err.body).unwrap_or_else(|_| "{}".into());
                    Ok(Event::default().event("s2_error").data(data))
                }
            }
        })
        .chain(futures_util::stream::once(async {
            Ok(Event::default()
                .event("done")
                .data(r#"{"reason":"complete"}"#))
        }));

    let mut response = Sse::new(sse_stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-cache"),
    );
    response.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        header::HeaderValue::from_static("no"),
    );
    Ok(response)
}
