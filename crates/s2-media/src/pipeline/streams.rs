use super::*;

// ============================================================================
// Reactive File Image Stream (`watch '.\pic.jpg' as mjpeg`)
// ============================================================================

pub(super) struct ImageSignals(linqr_fs::PathSignals, #[cfg(test)] String);

// Multiple independent pipelines may attach and detach during the same test.
#[cfg(test)]
static IMAGE_WATCHERS: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[cfg(test)]
pub(super) fn watcher_count(path: &Path) -> usize {
    let path = normalize_file_path(&path.to_string_lossy());
    IMAGE_WATCHERS
        .lock()
        .unwrap()
        .iter()
        .filter(|p| **p == path)
        .count()
}

impl ImageSignals {
    pub(super) fn changed(&mut self) -> bool {
        use futures_util::{FutureExt, StreamExt};
        self.0.next().now_or_never().flatten().is_some()
    }

    pub(super) fn attach(path: &str) -> Option<Self> {
        let signals = linqr_fs::fs.file_signals(path).ok()?;
        #[cfg(test)]
        IMAGE_WATCHERS.lock().unwrap().push(path.to_owned());
        Some(Self(
            signals,
            #[cfg(test)]
            path.to_owned(),
        ))
    }
}

#[cfg(test)]
impl Drop for ImageSignals {
    fn drop(&mut self) {
        let mut watchers = IMAGE_WATCHERS.lock().unwrap();
        let index = watchers.iter().position(|p| p == &self.1).unwrap();
        watchers.swap_remove(index);
    }
}

struct FileImageStreamState {
    signals: Option<ImageSignals>,
    adapter: Arc<dyn MediaAdapter>,
    path: String,
    opts: DisplayCaptureOptions,
    prefer_jpeg: bool,
    take: Option<usize>,
    deadline: Option<tokio::time::Instant>,
    emitted: usize,
    last_sig: Option<(Option<SystemTime>, u64)>,
    tracker: ScreenPhysicsTracker,
    initialized: bool,
    done: bool,
}

/// Streams a reactive [`DisplayStreamPacket`] feed backed by a local image file on disk.
///
/// Decode immediately and wait for native invalidations. Only hosts that fail
/// to attach a watcher use the bounded metadata polling fallback.
pub fn stream_file_image_raw(
    adapter: Arc<dyn MediaAdapter>,
    path: String,
    width: Option<u32>,
    mode: DisplayColorMode,
    prefer_jpeg: bool,
    take: Option<usize>,
    within: Option<Duration>,
) -> Pin<Box<dyn Stream<Item = Result<DisplayStreamPacket, S2Error>> + Send>> {
    let normalized_path = normalize_file_path(&path);
    let opts = DisplayCaptureOptions {
        width,
        mode,
        compression: DisplayCompression::Auto,
    };
    let deadline = within.map(|d| tokio::time::Instant::now() + d);

    let init = FileImageStreamState {
        signals: None,
        adapter,
        path: normalized_path,
        opts,
        prefer_jpeg,
        take,
        deadline,
        emitted: 0,
        last_sig: None,
        tracker: ScreenPhysicsTracker::new(),
        initialized: false,
        done: false,
    };

    Box::pin(stream::unfold(init, |mut st| async move {
        if st.done {
            return None;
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

            if st.initialized {
                let wait = async {
                    use futures_util::StreamExt;
                    if let Some(signals) = &mut st.signals {
                        signals.0.next().await?;
                        // Allow the writer to complete a truncate/write pair.
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    } else {
                        tokio::time::sleep(FILE_IMAGE_POLL_INTERVAL).await;
                    }
                    Some(())
                };
                let notification = if let Some(end) = st.deadline {
                    tokio::time::timeout_at(end, wait).await.ok()?
                } else {
                    wait.await
                };
                if notification.is_none() {
                    st.done = true;
                    st.signals = None;
                    return Some((
                        Err(S2Error::Adapter("File image watcher closed".into())),
                        st,
                    ));
                }
                let sig = file_signature(&st.path);
                let previous = std::mem::replace(&mut st.last_sig, sig);
                if sig.is_none() || (st.signals.is_none() && sig == previous) {
                    continue;
                }
            } else {
                st.initialized = true;
                if st.take != Some(1) {
                    st.signals = ImageSignals::attach(&st.path);
                }
                st.last_sig = file_signature(&st.path);
            }

            let adapter_ref = Arc::clone(&st.adapter);
            let path_ref = st.path.clone();
            let decoded =
                tokio::task::spawn_blocking(move || adapter_ref.decode_image_file(&path_ref))
                    .await
                    .map_err(|e| {
                        S2Error::Adapter(format!("file image decode task join error: {e}"))
                    })
                    .and_then(|r| r);

            match decoded {
                Ok(raw) => {
                    let packet = st.tracker.process_encoded(
                        st.adapter.as_ref(),
                        &raw,
                        st.opts,
                        st.prefer_jpeg,
                        now_epoch_ms(),
                        false,
                    );
                    st.emitted += 1;
                    if st.take == Some(st.emitted) {
                        st.signals = None;
                    }
                    return Some((Ok(packet), st));
                }
                Err(err) => {
                    st.done = true;
                    st.signals = None;
                    return Some((Err(err), st));
                }
            }
        }
    }))
}

struct FileMediaRawStreamState {
    adapter: Arc<dyn MediaAdapter>,
    rx: tokio::sync::mpsc::Receiver<Result<RawDisplayImage, S2Error>>,
    opts: DisplayCaptureOptions,
    prefer_jpeg: bool,
    take: Option<usize>,
    deadline: Option<tokio::time::Instant>,
    emitted: usize,
    tracker: ScreenPhysicsTracker,
    done: bool,
}

/// Streams a [`DisplayStreamPacket`] feed (MJPEG / PNG / JPEG) extracted from a local
/// multi-track video file (`FileMedia` with `want_video = true, want_audio = false`).
// Keep the public stream controls independent of the CLI pipeline model.
#[allow(clippy::too_many_arguments)]
pub fn stream_file_media_raw(
    adapter: Arc<dyn MediaAdapter>,
    path: String,
    width: Option<u32>,
    mode: DisplayColorMode,
    loop_media: bool,
    prefer_jpeg: bool,
    take: Option<usize>,
    within: Option<Duration>,
) -> Pin<Box<dyn Stream<Item = Result<DisplayStreamPacket, S2Error>> + Send>> {
    let normalized_path = normalize_file_path(&path);
    let opts = DisplayCaptureOptions {
        width,
        mode,
        compression: DisplayCompression::Auto,
    };
    let deadline = within.map(|d| tokio::time::Instant::now() + d);
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<RawDisplayImage, S2Error>>(8);

    let reader_adapter = Arc::clone(&adapter);
    let open_opts = MediaFileOpenOptions {
        path: normalized_path,
        want_video: true,
        want_audio: false,
        target_width: width,
        color_mode: mode,
        loop_media,
    };
    std::thread::spawn(move || {
        let mut reader = match reader_adapter.open_media_file(open_opts) {
            Ok(r) => r,
            Err(err) => {
                let _ = tx.blocking_send(Err(err));
                return;
            }
        };
        loop {
            match reader.next_packet() {
                Ok(MediaFilePacket::VideoFrame { image, .. }) => {
                    if tx.blocking_send(Ok(image)).is_err() {
                        break;
                    }
                }
                Ok(MediaFilePacket::AudioChunk(_)) => continue,
                Ok(MediaFilePacket::EndOfStream) => break,
                Err(err) => {
                    let _ = tx.blocking_send(Err(err));
                    break;
                }
            }
        }
    });

    let init = FileMediaRawStreamState {
        adapter,
        rx,
        opts,
        prefer_jpeg,
        take,
        deadline,
        emitted: 0,
        tracker: ScreenPhysicsTracker::new(),
        done: false,
    };

    Box::pin(stream::unfold(init, |mut st| async move {
        if st.done {
            return None;
        }
        if st.take.is_some_and(|max| st.emitted >= max) {
            return None;
        }
        let next_item = if let Some(dl) = st.deadline {
            let now = tokio::time::Instant::now();
            if now >= dl {
                return None;
            }
            match tokio::time::timeout(dl.saturating_duration_since(now), st.rx.recv()).await {
                Ok(item) => item,
                Err(_) => return None,
            }
        } else {
            st.rx.recv().await
        };

        match next_item {
            Some(Ok(raw)) => {
                let packet = st.tracker.process_encoded(
                    st.adapter.as_ref(),
                    &raw,
                    st.opts,
                    st.prefer_jpeg,
                    now_epoch_ms(),
                    false,
                );
                st.emitted += 1;
                Some((Ok(packet), st))
            }
            Some(Err(err)) => {
                st.done = true;
                Some((Err(err), st))
            }
            None => None,
        }
    }))
}
