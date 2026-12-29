use super::*;
struct ConsoleWatchState {
    engine: Arc<S2Engine>,
    spec: WatchSpec,
    vt_key: Option<String>,
    interval: Duration,
    prev: Option<ConsoleScreen>,
    seq: u64,
    emitted: usize,
    deadline: Option<tokio::time::Instant>,
    done: bool,
}

/// Starts a demand-activated incremental virtual console diff stream (`system.console`).
///
/// Zero background threads and 0% idle load when dropped. Polls
/// [`DesktopAdapter::namespace_console_screen`] at `spec.interval` (default `500ms`,
/// clamped to a `100ms` floor), emits an initial `full: true` [`ConsoleDiffEvent`] (unless
/// `spec.no_initial` is set), and subsequently emits **only** when [`ConsoleScreen::diff_from`]
/// detects changed rows, dimensions, active state, or cursor movement.
pub fn watch_console_stream(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<ConsoleDiffEvent, S2Error>> + Send>> {
    let revision = engine.policy_revision();
    let owner = engine.policy_revision.clone();
    crate::watch::until_replaced(
        owner,
        revision,
        watch_console_stream_authorized(engine, spec),
    )
}

fn watch_console_stream_authorized(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<ConsoleDiffEvent, S2Error>> + Send>> {
    if let Some(target) = spec
        .console
        .as_ref()
        .map(ConsoleWatchTarget::policy_namespace)
        && let Err(e) = engine.check_policy(
            &target,
            s2_spec::PolicyVerb::Stream,
            engine.caller_ring,
            engine.caller_read_only,
        )
    {
        return Box::pin(stream::once(async move { Err(e) }));
    }
    let Some(target) = spec.console.clone() else {
        return Box::pin(stream::once(async {
            Err(S2Error::Parse {
                message: "missing console target in watch specification".into(),
                hint: "Try `s2 watch console.screen` or `s2 watch console/tty1.screen`.".into(),
            })
        }));
    };

    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
    let interval = spec.interval.max(Duration::from_millis(100));

    let init = ConsoleWatchState {
        engine,
        spec,
        vt_key: target.vt_key,
        interval,
        prev: None,
        seq: 0,
        emitted: 0,
        deadline,
        done: false,
    };

    Box::pin(stream::unfold(init, |mut st| async move {
        if st.done {
            return None;
        }

        loop {
            if st.spec.take.is_some_and(|max| st.emitted >= max) {
                return None;
            }
            if let Some(dl) = st.deadline
                && tokio::time::Instant::now() >= dl
            {
                return None;
            }

            if st.prev.is_some() {
                let mut wait_dur = st.interval;
                if let Some(dl) = st.deadline {
                    let now = tokio::time::Instant::now();
                    if now >= dl {
                        return None;
                    }
                    wait_dur = wait_dur.min(dl.saturating_duration_since(now));
                }
                tokio::time::sleep(wait_dur).await;
                if let Some(dl) = st.deadline
                    && tokio::time::Instant::now() >= dl
                {
                    return None;
                }
            }

            let adapter = Arc::clone(st.engine.adapter());
            let vt_key = st.vt_key.clone();
            let read_res = tokio::task::spawn_blocking(move || {
                adapter.namespace_console_screen(vt_key.as_deref())
            })
            .await;

            let screen = match read_res {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    st.done = true;
                    return Some((Err(e), st));
                }
                Err(e) => {
                    st.done = true;
                    return Some((
                        Err(S2Error::Adapter(format!(
                            "console watch task join error: {e}"
                        ))),
                        st,
                    ));
                }
            };

            let ts = now_epoch_ms();
            let is_initial = st.prev.is_none();
            let next_seq = st.seq + 1;
            let diff = screen.diff_from(st.prev.as_ref(), next_seq, ts);
            st.prev = Some(screen);

            if is_initial && st.spec.no_initial {
                continue;
            }

            if let Some(ev) = diff {
                st.seq = next_seq;
                st.emitted += 1;
                return Some((Ok(ev), st));
            }
        }
    }))
}

#[cfg(feature = "media")]
pub use capture::*;
#[cfg(feature = "media")]
mod capture {
    use super::*;

    fn scalar_projection<T: Queryable>(
        engine: &S2Engine,
        mut query: WireQuery,
        extras: &[&str],
    ) -> Result<Selection<T>, S2Error> {
        if let Some(fields) = &mut query.select {
            fields.retain(|f| !extras.contains(&f.as_str()));
        }
        Selection::with_permit(
            &query,
            s2_spec::permits::permit_for_authorized_source(engine.caller_ring),
        )
    }

    fn requested(query: &WireQuery, field: &str) -> bool {
        query
            .select
            .as_ref()
            .is_none_or(|fields| fields.iter().any(|f| f == field))
    }

    fn project_spectrum_frame(
        frame: &AudioSpectrumFrame,
        plan: &Selection<s2_spec::AudioSpectrumScalar>,
        query: &WireQuery,
    ) -> Result<Option<Value>, S2Error> {
        let Some((_, mut row)) = plan.event(&frame.to_scalar())? else {
            return Ok(None);
        };
        if requested(query, "bands") {
            row["bands"] = serde_json::json!(frame.bands);
        }
        if requested(query, "channels") {
            row["channels"] = serde_json::json!(frame.channels);
        }
        Ok(Some(row))
    }

    struct SpectrumWatchState {
        filter: Selection<s2_spec::AudioSpectrumScalar>,
        sub: Option<AnalyzedTapSubscription>,
        options: SpectrumOptions,
        spec: WatchSpec,
        seq: u64,
        emitted: usize,
        last_emit: Option<tokio::time::Instant>,
        deadline: Option<tokio::time::Instant>,
        pending_err: Option<S2Error>,
        done: bool,
    }

    /// Starts a demand-activated FFT audio spectrum stream backed by [`crate::dsp::AudioTapHub`].
    ///
    /// Uses the hub's shared upstream FFT analyzer so concurrent subscribers requesting different
    /// `(layout, bins)` and `LinqR` filters pay O(1) FFT cost.
    pub fn stream_audio_spectrum(
        engine: Arc<S2Engine>,
        spec: WatchSpec,
    ) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
        let revision = engine.policy_revision();
        let owner = engine.policy_revision.clone();
        crate::watch::until_replaced(
            owner,
            revision,
            stream_audio_spectrum_authorized(engine, spec),
        )
    }

    fn stream_audio_spectrum_authorized(
        engine: Arc<S2Engine>,
        spec: WatchSpec,
    ) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
        if let Some(target) = spec
            .spectrum
            .as_ref()
            .map(SpectrumWatchTarget::policy_namespace)
            && let Err(e) = engine.check_policy(
                &target,
                s2_spec::PolicyVerb::Stream,
                engine.caller_ring,
                engine.caller_read_only,
            )
        {
            return Box::pin(stream::once(async move { Err(e) }));
        }
        let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
        let target = match spec.spectrum.clone() {
            Some(t) => t,
            None => {
                return Box::pin(stream::once(async {
                    Err(S2Error::Parse {
                        message: "missing audio spectrum target in watch specification".into(),
                        hint: "Try `s2 watch audio.playback.spectrum bins=24 layout=mono`.".into(),
                    })
                }));
            }
        };

        let filter =
            match scalar_projection(&engine, spec.wire_query.clone(), &["bands", "channels"]) {
                Ok(f) => f,
                Err(e) => return Box::pin(stream::once(async move { Err(e) })),
            };
        let (sub, pending_err) = match engine.audio_tap_hub().subscribe_analyzed(
            &engine.media_adapter(),
            target.device_key.as_deref(),
            target.direction,
        ) {
            Ok(s) => (Some(s), None),
            Err(e) => (None, Some(e)),
        };

        let init = SpectrumWatchState {
            filter,
            sub,
            options: target.options,
            spec,
            seq: 0,
            emitted: 0,
            last_emit: None,
            deadline,
            pending_err,
            done: false,
        };

        Box::pin(stream::unfold(init, |mut st| async move {
            if st.done {
                return None;
            }
            if let Some(err) = st.pending_err.take() {
                st.done = true;
                return Some((Err(err), st));
            }

            let cadence = st.spec.interval.max(Duration::from_millis(5));

            loop {
                if st.spec.take.is_some_and(|max| st.emitted >= max) {
                    return None;
                }
                if let Some(dl) = st.deadline
                    && tokio::time::Instant::now() >= dl
                {
                    return None;
                }

                let sub = st.sub.as_mut()?;

                let recv_outcome = if let Some(dl) = st.deadline {
                    match tokio::time::timeout_at(dl, sub.rx.recv()).await {
                        Ok(res) => res,
                        Err(_) => return None,
                    }
                } else {
                    sub.rx.recv().await
                };

                let analyzed = match recv_outcome {
                    Ok(a) => a,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                };

                let now = tokio::time::Instant::now();
                if let Some(prev) = st.last_emit
                    && now.duration_since(prev) < cadence
                {
                    continue;
                }

                let frame = analyzed.project(st.options);

                let row = match project_spectrum_frame(&frame, &st.filter, &st.spec.wire_query) {
                    Ok(Some(v)) => v,
                    Ok(None) => continue,
                    Err(e) => {
                        st.done = true;
                        st.sub = None;
                        return Some((Err(e), st));
                    }
                };

                st.last_emit = Some(now);
                st.seq += 1;
                st.emitted += 1;
                let event = if st.seq == 1 {
                    StreamEventKind::snapshot
                } else {
                    StreamEventKind::changed
                };
                let ev = S2StreamEvent {
                    seq: st.seq,
                    timestamp_ms: frame.ts_ms,
                    domain: "system.audio.playback.spectrum".to_owned(),
                    event,
                    key: frame.device_id,
                    changed_fields: Vec::new(),
                    row,
                };
                return Some((Ok(ev), st));
            }
        }))
    }

    use s2_media::filter::{frame_filter_for_ring, matches_frame};

    fn serialize_display_packet(
        packet: &DisplayStreamPacket,
        plan: &Selection<s2_spec::DisplayPreviewScalar>,
        encode: bool,
    ) -> Result<Value, S2Error> {
        let (_, mut row) = plan
            .event(&packet.frame.to_scalar())?
            .ok_or_else(|| query_error("display.capture", "Frame outside projection permit"))?;
        if encode {
            row["data_b64"] = Value::String(packet.frame_with_b64().data_b64);
        }
        Ok(row)
    }

    struct DisplayRawWatchState {
        filter: Option<AuthorizedRule<s2_spec::DisplayPreviewScalar>>,
        sub: Option<DisplayCaptureSubscription>,
        spec: WatchSpec,
        seen: u64,
        emitted: usize,
        deadline: Option<tokio::time::Instant>,
        pending_err: Option<S2Error>,
        done: bool,
    }

    /// Starts a demand-activated raw display stream backed by [`crate::display::DisplayCaptureHub`].
    ///
    /// Emits [`DisplayStreamPacket`] with full LinqR `where` filtering, `take`, `within`,
    /// `changes_only`, and **zero Base64 encoding** — ideal for `multipart/x-mixed-replace`
    /// and binary frame streaming.
    pub fn stream_display_raw(
        engine: Arc<S2Engine>,
        spec: WatchSpec,
    ) -> Pin<Box<dyn Stream<Item = Result<DisplayStreamPacket, S2Error>> + Send>> {
        let revision = engine.policy_revision();
        let owner = engine.policy_revision.clone();
        crate::watch::until_replaced(owner, revision, stream_display_raw_authorized(engine, spec))
    }

    fn stream_display_raw_authorized(
        engine: Arc<S2Engine>,
        spec: WatchSpec,
    ) -> Pin<Box<dyn Stream<Item = Result<DisplayStreamPacket, S2Error>> + Send>> {
        if let Some(target) = spec
            .display
            .as_ref()
            .map(DisplayWatchTarget::policy_namespace)
            && let Err(e) = engine.check_policy(
                &target,
                s2_spec::PolicyVerb::Stream,
                engine.caller_ring,
                engine.caller_read_only,
            )
        {
            return Box::pin(stream::once(async move { Err(e) }));
        }
        if let Some(ref pipeline) = spec.pipeline {
            if let Err(e) = crate::admission::check_pipeline_policy(
                &engine,
                pipeline,
                engine.caller_ring,
                engine.caller_read_only,
            ) {
                return Box::pin(stream::once(async move { Err(e) }));
            }
            if let Some((path, width, mode)) = pipeline.single_file_image() {
                let prefer_jpeg = pipeline.output.prefers_jpeg();
                return stream_file_image_raw(
                    engine.media_adapter(),
                    path.to_owned(),
                    width,
                    mode,
                    prefer_jpeg,
                    spec.take.or(pipeline.take),
                    spec.within.or(pipeline.within),
                );
            }
            if let Some((path, width, mode, loop_media)) = pipeline.single_file_media_visual() {
                let prefer_jpeg = pipeline.output.prefers_jpeg();
                return stream_file_media_raw(
                    engine.media_adapter(),
                    path.to_owned(),
                    width,
                    mode,
                    loop_media,
                    prefer_jpeg,
                    spec.take.or(pipeline.take),
                    spec.within.or(pipeline.within),
                );
            }
        }

        let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
        let target = match spec.display.clone() {
            Some(t) => t,
            None => {
                return Box::pin(stream::once(async {
                    Err(S2Error::Parse {
                        message: "missing display target in watch specification".into(),
                        hint: "Try `s2 watch display.capture width=256 mode=rgb every 500ms`."
                            .into(),
                    })
                }));
            }
        };

        let filter = match frame_filter_for_ring(Some(&spec.wire_query), engine.caller_ring) {
            Ok(f) => f,
            Err(e) => return Box::pin(stream::once(async move { Err(e) })),
        };
        let prefer_jpeg = spec.output_format.is_some_and(S2OutputFormat::prefers_jpeg);
        let (sub, pending_err) = match engine.display_capture_hub().subscribe(
            &engine.media_adapter(),
            target.monitor_key.as_deref(),
            target.options,
            prefer_jpeg,
            spec.interval,
        ) {
            Ok(s) => (Some(s), None),
            Err(e) => (None, Some(e)),
        };

        let init = DisplayRawWatchState {
            filter,
            sub,
            spec,
            seen: 0,
            emitted: 0,
            deadline,
            pending_err,
            done: false,
        };

        Box::pin(stream::unfold(init, |mut st| async move {
            if st.done {
                return None;
            }
            if let Some(err) = st.pending_err.take() {
                st.done = true;
                return Some((Err(err), st));
            }

            loop {
                if st.spec.take.is_some_and(|max| st.emitted >= max) {
                    return None;
                }
                if let Some(dl) = st.deadline
                    && tokio::time::Instant::now() >= dl
                {
                    return None;
                }

                let sub = st.sub.as_mut()?;
                let recv_outcome = if let Some(dl) = st.deadline {
                    match tokio::time::timeout_at(dl, sub.rx.recv()).await {
                        Ok(res) => res,
                        Err(_) => return None,
                    }
                } else {
                    sub.rx.recv().await
                };

                let item = match recv_outcome {
                    Ok(it) => it,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                };

                let packet = match item.as_ref() {
                    Ok(pkt) => pkt.clone(),
                    Err(e) => {
                        st.done = true;
                        st.sub = None;
                        return Some((Err(e.clone()), st));
                    }
                };

                st.seen += 1;
                if st.spec.no_initial && st.seen == 1 {
                    continue;
                }

                match matches_frame(st.filter.as_ref(), || packet.frame.to_scalar()) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(e) => {
                        st.done = true;
                        st.sub = None;
                        return Some((Err(e), st));
                    }
                }

                st.emitted += 1;
                return Some((Ok(packet), st));
            }
        }))
    }

    /// Starts a reactive display capture stream with motion, changed percentage, luma,
    /// dominant color, encoder metadata, and lazy base64 payloads (`system.display.capture` / `preview`).
    pub fn stream_display_capture(
        engine: Arc<S2Engine>,
        spec: WatchSpec,
    ) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
        // Raw capture has already applied the predicate. Compile only presentation here.
        let encode = requested(&spec.wire_query, "data_b64");
        let query = WireQuery {
            select: spec.wire_query.select.clone(),
            ..Default::default()
        };
        let plan = match scalar_projection(&engine, query, &["data_b64"]) {
            Ok(p) => p,
            Err(e) => return watch_error(e),
        };
        let mut seq = 0;
        Box::pin(stream_display_raw(engine, spec).map(move |item| {
            let packet = item?;
            let row = serialize_display_packet(&packet, &plan, encode)?;
            seq += 1;
            Ok(S2StreamEvent {
                seq,
                timestamp_ms: packet.frame.ts_ms,
                domain: "system.display.capture".to_owned(),
                event: if seq == 1 {
                    StreamEventKind::snapshot
                } else {
                    StreamEventKind::changed
                },
                key: packet.frame.monitor_id,
                changed_fields: Vec::new(),
                row,
            })
        }))
    }
}
