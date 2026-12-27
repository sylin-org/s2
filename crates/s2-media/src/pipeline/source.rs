//! Source acquisition and pacing. Each enabled file is demultiplexed once.
use super::*;

use linqr_wire::AuthorizedRule;
use s2_spec::DisplayPreviewScalar;

struct Screen {
    key: Option<String>,
    options: DisplayCaptureOptions,
    session: Option<Box<dyn DisplayCaptureSession>>,
    filter: Option<AuthorizedRule<DisplayPreviewScalar>>,
    tracker: ScreenPhysicsTracker,
    interval: Duration,
    next: Duration,
}
struct Still {
    path: String,
    signature: Option<(Option<SystemTime>, u64)>,
    signals: Option<ImageSignals>,
    last: VideoPacket,
    check: Duration,
    heartbeat: Duration,
}
enum Input {
    Live(AudioTapSubscription),
    File {
        reader: Box<dyn MediaFileReaderSession>,
        pending: VecDeque<MediaFilePacket>,
    },
    Screen(Box<Screen>),
    Still(Still),
    External,
    Closed,
}
/// Some readers rewind presentation time on every pass, others already
/// provide a continuous clock. Preserve native timing within each pass.
#[derive(Default)]
struct LoopClock {
    offset: u64,
    previous: Option<u64>,
}

impl LoopClock {
    fn advance(&mut self, pts: u64, fps: u32) -> u64 {
        if let Some(last) = self.previous
            && pts.saturating_add(self.offset) < last
        {
            self.offset = last
                .saturating_add(1_000_000 / u64::from(fps.max(1)))
                .saturating_sub(pts);
        }
        let at = pts.saturating_add(self.offset);
        self.previous = Some(at);
        at
    }
}

struct Track {
    id: NodeId,
    input: Input,
    clock_us: u64,
    physics: ScreenPhysicsTracker,
    first: Option<RawDisplayImage>,
    first_pts: u64,
    loop_clock: Option<LoopClock>,
    drives_output: bool,
    want_audio: bool,
    want_video: bool,
}

pub(super) struct Inputs {
    tracks: Vec<Track>,
    pub sink: SinkNode,
    pub fps: u32,
    pub audio: Option<(u32, u16)>,
    pub preview: Option<RawDisplayImage>,
    pub options: DisplayCaptureOptions,
    pub finite: bool,
    pub lagged: u64,
    adapter: Arc<dyn MediaAdapter>,
    realtime: bool,
}

fn opts(width: Option<u32>, mode: DisplayColorMode) -> DisplayCaptureOptions {
    DisplayCaptureOptions {
        width,
        mode,
        compression: DisplayCompression::Auto,
    }
}
fn visual(
    physics: &mut ScreenPhysicsTracker,
    image: RawDisplayImage,
    pts_us: u64,
    keyframe_hint: bool,
) -> VideoPacket {
    let (luma, motion) = physics.observe_rgb(&image);
    VideoPacket {
        pts_us,
        width: image.width,
        height: image.height,
        motion,
        luma,
        keyframe_hint,
        rgb: image.rgb.into(),
    }
}
impl Inputs {
    pub fn open(
        graph: &MediaGraph,
        adapter: Arc<dyn MediaAdapter>,
        hub: &AudioTapHub,
    ) -> Result<Self, S2Error> {
        let sink = graph
            .nodes
            .iter()
            .find_map(|n| {
                if let Node::Sink(s) = n {
                    Some(*s)
                } else {
                    None
                }
            })
            .expect("validated sink");
        let data = graph.upstream(false);
        let mut tracks = Vec::new();
        let mut audio_formats = HashMap::new();
        let mut preview = None;
        let mut fps = 30;
        let mut options = opts(None, DisplayColorMode::Rgb);
        let mut realtime = false;
        for (id, node) in graph.nodes.iter().enumerate() {
            let Node::Source(src) = node else { continue };
            let wired = |kind: PortKind| {
                graph
                    .edges
                    .iter()
                    .any(|e| e.from.node == id && e.from.port == kind.name())
            };
            let mut track = Track {
                id,
                input: Input::Closed,
                clock_us: 0,
                physics: ScreenPhysicsTracker::new(),
                first: None,
                first_pts: 0,
                loop_clock: None,
                drives_output: data.contains(&id),
                want_audio: wired(PortKind::Audio),
                want_video: wired(PortKind::Video),
            };
            let scale = graph
                .edges
                .iter()
                .find_map(|e| {
                    if e.from.node == id
                        && let Node::Pass(PassNode::Scale { width, mode }) = graph.nodes[e.to.node]
                    {
                        Some(opts(width, mode))
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| opts(None, DisplayColorMode::Rgb));
            match src {
                SourceNode::LiveAudio {
                    device_key,
                    direction,
                    channels,
                } => {
                    let tap = hub.subscribe(&adapter, device_key.as_deref(), *direction)?;
                    audio_formats.insert(
                        id,
                        (
                            tap.info.sample_rate_hz,
                            u16::from(tap.info.native_channels),
                            *channels,
                        ),
                    );
                    track.input = Input::Live(tap);
                    realtime = true;
                }
                SourceNode::ExternalControl { .. } => track.input = Input::External,
                SourceNode::ScreenCapture {
                    monitor_key,
                    interval,
                    motion_filter,
                } => {
                    let filter = crate::filter::frame_filter(motion_filter.as_deref())?;
                    let interval = (*interval).max(Duration::from_millis(8));
                    fps = (1.0 / interval.as_secs_f64()).round().max(1.0) as u32;
                    let raw = adapter.capture_display_screenshot(monitor_key.as_deref(), scale)?;
                    track.first = Some(raw);
                    track.input = Input::Screen(Box::new(Screen {
                        key: monitor_key.clone(),
                        options: scale,
                        session: None,
                        filter,
                        tracker: ScreenPhysicsTracker::new(),
                        interval,
                        next: interval,
                    }));
                    realtime = true;
                }
                SourceNode::FileImage { path } => {
                    let signals = ImageSignals::attach(path);
                    let signature = file_signature(path);
                    let raw = adapter.decode_image_file(path)?;
                    fps = 1;
                    let last = visual(&mut track.physics, raw.clone(), 0, true);
                    track.input = Input::Still(Still {
                        path: path.clone(),
                        signature,
                        signals,
                        last,
                        check: FILE_IMAGE_POLL_INTERVAL,
                        heartbeat: STATIC_IMAGE_HEARTBEAT_INTERVAL,
                    });
                    track.first = Some(raw);
                }
                SourceNode::FileMedia {
                    path,
                    loop_media,
                    channels,
                    ..
                } => {
                    let mut reader = adapter.open_media_file(MediaFileOpenOptions {
                        path: path.clone(),
                        want_audio: track.want_audio,
                        want_video: track.want_video,
                        target_width: scale.width,
                        color_mode: scale.mode,
                        loop_media: *loop_media,
                    })?;
                    let probe = reader.probe();
                    track.want_audio &= probe.has_audio;
                    track.want_video &= probe.has_video;
                    if !track.want_audio && !track.want_video {
                        return Err(S2Error::Adapter("file lacks the selected tracks".into()));
                    }
                    if track.want_audio {
                        audio_formats.insert(
                            id,
                            (
                                probe.sample_rate_hz.unwrap_or(48000),
                                probe.channels.unwrap_or(2),
                                *channels,
                            ),
                        );
                    }
                    let mut pending = VecDeque::new();
                    if track.want_video {
                        track.loop_clock = loop_media.then(LoopClock::default);
                        fps = probe.fps.unwrap_or(30.0).round().clamp(1.0, 240.0) as u32;
                        // Bound audio read-ahead while negotiating video dimensions.
                        while pending.len() < 128 {
                            match reader.next_packet()? {
                                MediaFilePacket::VideoFrame { image, pts_ms } => {
                                    track.first = Some(image);
                                    track.first_pts = pts_ms.saturating_mul(1000);
                                    break;
                                }
                                MediaFilePacket::EndOfStream => break,
                                packet => pending.push_back(packet),
                            }
                        }
                        if track.first.is_none() {
                            return Err(S2Error::Adapter(
                                "no video frame within startup budget".into(),
                            ));
                        }
                    }
                    track.input = Input::File { reader, pending };
                }
            }
            if let Some(first) = &track.first {
                let mut frame = first.clone();
                // The encoder needs the final dimensions before its first poll.
                let mut current = id;
                while let Some(edge) = graph
                    .edges
                    .iter()
                    .find(|e| e.from.node == current && e.from.port == "video")
                {
                    current = edge.to.node;
                    if let Node::Pass(PassNode::Scale { width, mode }) = graph.nodes[current] {
                        let packet =
                            visual(&mut ScreenPhysicsTracker::new(), frame.clone(), 0, true);
                        let scaled = ScalePass { width, mode }.process(packet)?;
                        frame.width = scaled.width;
                        frame.height = scaled.height;
                        frame.rgb = scaled.rgb.to_vec();
                        options.mode = mode;
                    }
                }
                preview = Some(if sink == SinkNode::Mp4 {
                    ensure_even_rgb(frame)
                } else {
                    frame
                });
            }
            tracks.push(track);
        }

        // Only audio edges leading to the sink determine output format.
        // A control microphone must never select the main track's clock.
        let mut stack = vec![
            graph
                .nodes
                .iter()
                .position(|n| matches!(n, Node::Sink(_)))
                .unwrap(),
        ];
        let mut seen = std::collections::HashSet::new();
        let mut format = None;
        let mut channels = None;
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            if let Some(&(rate, native, layout)) = audio_formats.get(&id) {
                format.get_or_insert((rate.max(8000), native.clamp(1, 8)));
                channels = channels.or_else(|| layout.and_then(AudioChannelLayout::channel_count));
            }
            stack.extend(
                graph
                    .edges
                    .iter()
                    .rev()
                    .filter(|e| e.to.node == id && e.to.port == "audio")
                    .map(|e| e.from.node),
            );
        }
        let audio = format.map(|(rate, ch)| (rate, channels.map_or(ch, |n| n.clamp(1, 8) as u16)));
        Ok(Self {
            tracks,
            sink,
            fps,
            audio,
            preview,
            options,
            finite: graph.is_finite(),
            lagged: 0,
            adapter,
            realtime,
        })
    }

    /// Still images and screens wake at their scheduled deadlines. Audio
    /// receivers have no blocking wait that can also observe cancellation.
    pub fn idle_delay(&self, elapsed: Duration) -> Duration {
        self.tracks
            .iter()
            .filter_map(|t| match &t.input {
                Input::Closed | Input::External => None,
                Input::Still(s) => Some(s.check.saturating_sub(elapsed)),
                Input::Screen(s) => Some(s.next.saturating_sub(elapsed)),
                Input::Live(_) | Input::File { .. } => Some(Duration::from_millis(4)),
            })
            .min()
            .unwrap_or(FILE_IMAGE_POLL_INTERVAL)
    }

    pub fn finished(&self) -> bool {
        self.tracks.iter().all(|t| {
            !t.drives_output
                || matches!(t.input, Input::Closed | Input::External)
                || (self.finite && matches!(t.input, Input::Still(_)))
        })
    }

    pub fn poll(
        &mut self,
        elapsed: Duration,
        force: bool,
        rt: &mut MediaGraphRuntime,
        arrivals: &mut Vec<(NodeId, Packet)>,
    ) -> Result<(), S2Error> {
        let now = elapsed.as_micros() as u64;
        let earliest = self
            .tracks
            .iter()
            .filter(|t| t.want_audio && matches!(t.input, Input::File { .. }))
            .map(|t| t.clock_us)
            .min()
            .unwrap_or(0);
        for track in &mut self.tracks {
            if !track.want_audio && matches!(track.input, Input::File { .. }) {
                // A probed video-only bundle cannot drive the audio clock.
                rt.end_source(track.id);
            }
            let mut pts = now;
            let mut keyframe = force;
            let mut audio = None;
            let mut image = track.first.take();
            if image.is_some() {
                pts = track.first_pts;
                keyframe = true;
            }
            match &mut track.input {
                Input::Closed | Input::External => continue,
                Input::Live(tap) => match tap.rx.try_recv() {
                    Ok(chunk) => audio = Some(Arc::unwrap_or_clone(chunk)),
                    Err(broadcast::error::TryRecvError::Closed) => {
                        track.input = Input::Closed;
                        rt.end_source(track.id);
                    }
                    Err(broadcast::error::TryRecvError::Lagged(n)) => {
                        self.lagged += n;
                        continue;
                    }
                    Err(broadcast::error::TryRecvError::Empty) => continue,
                },
                Input::File { reader, pending } if image.is_none() => {
                    if (self.realtime && track.clock_us > now + 20_000)
                        || (track.want_audio && track.clock_us > earliest + 1000)
                    {
                        continue;
                    }
                    match pending
                        .pop_front()
                        .map_or_else(|| reader.next_packet(), Ok)?
                    {
                        MediaFilePacket::EndOfStream => {
                            track.input = Input::Closed;
                            rt.end_source(track.id);
                        }
                        MediaFilePacket::AudioChunk(chunk) if track.want_audio => {
                            audio = Some(chunk)
                        }
                        MediaFilePacket::VideoFrame {
                            image: frame,
                            pts_ms,
                        } if track.want_video => {
                            image = Some(frame);
                            pts = pts_ms.saturating_mul(1000);
                        }
                        _ => continue,
                    }
                }
                Input::Still(still) if image.is_none() => {
                    if elapsed >= still.check {
                        still.check = elapsed + FILE_IMAGE_POLL_INTERVAL;
                        let sig = file_signature(&still.path);
                        let notified = still.signals.as_mut().is_some_and(|s| s.changed());
                        if sig.is_some()
                            && (sig != still.signature || notified)
                            && let Ok(raw) = self.adapter.decode_image_file(&still.path)
                        {
                            still.last = visual(&mut track.physics, raw, now, true);
                            still.signature = sig;
                            keyframe = true;
                        }
                    }
                    if keyframe || (self.sink == SinkNode::Mp4 && elapsed >= still.heartbeat) {
                        still.heartbeat = elapsed + STATIC_IMAGE_HEARTBEAT_INTERVAL;
                        still.last.pts_us = now;
                        arrivals.push((track.id, Packet::Video(still.last.clone())));
                    }
                    continue;
                }
                Input::Screen(screen) => {
                    if image.is_some() {
                        screen.session = self
                            .adapter
                            .open_display_session(screen.key.as_deref(), screen.options)
                            .and_then(Result::ok);
                    } else {
                        if elapsed < screen.next && !force {
                            continue;
                        }
                        screen.next = elapsed.saturating_add(screen.interval);
                        if let Some(session) = &mut screen.session {
                            match session.capture_next() {
                                Ok(Some(raw)) => image = Some(raw),
                                Ok(None) if !force => continue,
                                Ok(None) => {}
                                Err(_) => screen.session = None,
                            }
                        }
                        if image.is_none() {
                            image = Some(self.adapter.capture_display_screenshot(
                                screen.key.as_deref(),
                                screen.options,
                            )?);
                        }
                    }
                    if let Some(rule) = &screen.filter
                        && let Some(raw) = &image
                    {
                        let packet = screen.tracker.process_encoded(
                            self.adapter.as_ref(),
                            raw,
                            screen.options,
                            matches!(self.sink, SinkNode::Jpeg | SinkNode::Mjpeg),
                            now_epoch_ms(),
                            false,
                        );
                        if !crate::filter::matches_frame(Some(rule), || packet.frame.to_scalar())? {
                            continue;
                        }
                    }
                }
                _ => {}
            }
            if let Some(raw) = image {
                if let Some(clock) = &mut track.loop_clock {
                    pts = clock.advance(pts, self.fps);
                }
                if self.realtime && !track.want_audio && matches!(track.input, Input::File { .. }) {
                    track.clock_us = pts;
                }
                arrivals.push((
                    track.id,
                    Packet::Video(visual(&mut track.physics, raw, pts, keyframe)),
                ));
            }
            if let Some(chunk) = audio {
                let ch = chunk.native_channels.max(1) as u16;
                let rate = chunk.sample_rate_hz.max(1);
                let duration =
                    (chunk.samples.len() as u64 / ch as u64) * 1_000_000 / u64::from(rate);
                let packet = AudioPacket::new(track.clock_us, rate, ch, chunk.samples.into());
                track.clock_us = track.clock_us.saturating_add(duration);
                let packet = if let Some((rate, ch)) = self.audio {
                    align(packet, rate, ch)?
                } else {
                    packet
                };
                arrivals.push((track.id, Packet::Audio(packet)));
            }
        }
        Ok(())
    }
}

#[test]
fn loop_clock_preserves_native_intervals_and_bridges_rewinds() {
    let mut clock = LoopClock::default();
    let observed = [0, 40_000, 85_000, 0, 40_000, 85_000, 0].map(|pts| clock.advance(pts, 25));
    assert_eq!(
        observed,
        [0, 40_000, 85_000, 125_000, 165_000, 210_000, 250_000]
    );
}
