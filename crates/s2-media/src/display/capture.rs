//! Demand-activated display sessions shared by equivalent subscriptions.

use super::{DisplayStreamPacket, RawDisplayImage, ScreenPhysicsTracker};
use crate::adapter::{MediaAdapter, S2Error};
use s2_spec::{DisplayCaptureOptions, DisplayColorMode, DisplayCompression};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

/// Persistent OS-native display capture session (e.g. DXGI Desktop Duplication) held open
/// across frames by [`DisplayCaptureHub`] for zero-teardown high-FPS streaming.
pub trait DisplayCaptureSession: Send {
    /// A pipelined source can pace its requests at the requested interval.
    /// Returning true delegates pacing to that source until it fails.
    fn start_paced(&mut self, _interval: Duration) -> bool {
        false
    }

    /// Captures the next display frame.
    /// Returning `Ok(None)` indicates the hardware compositor reported zero visual
    /// changes since the previous frame (e.g. DXGI timeout), allowing the hub to
    /// reuse the previously encoded payload with zero CPU/encode cost.
    fn capture_next(&mut self) -> Result<Option<RawDisplayImage>, S2Error>;
}

/// Lookup key identifying a shared display capture + physics + encode stream.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DisplayHubKey {
    pub monitor_key: Option<String>,
    pub width: Option<u32>,
    pub mode: DisplayColorMode,
    pub compression: DisplayCompression,
    pub prefer_jpeg: bool,
    pub interval_us: u64,
}

struct ActiveDisplayCapture {
    tx: broadcast::WeakSender<Arc<Result<DisplayStreamPacket, S2Error>>>,
    stop: Arc<AtomicBool>,
    _join: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for ActiveDisplayCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Active subscriber handle to a shared [`DisplayCaptureHub`] capture stream.
///
/// Dropping the last subscriber for a [`DisplayHubKey`] immediately signals the
/// underlying capture+encode thread to exit (0% idle CPU).
pub struct DisplayCaptureSubscription {
    _capture: Arc<ActiveDisplayCapture>,
    pub rx: broadcast::Receiver<Arc<Result<DisplayStreamPacket, S2Error>>>,
}

impl DisplayCaptureSubscription {
    /// Returns the number of concurrent subscribers sharing this capture+encode worker.
    pub fn shared_subscriber_count(&self) -> usize {
        Arc::strong_count(&self._capture)
    }
}

/// Demand-activated shared broadcaster for display capture streams.
///
/// Multiple concurrent subscribers requesting the same `(monitor, width, mode, compression,
/// prefer_jpeg, interval_us)` share ONE background capture + screen-physics + encode worker
/// with zero Base64 overhead.
#[derive(Default)]
pub struct DisplayCaptureHub {
    streams: Mutex<HashMap<DisplayHubKey, Weak<ActiveDisplayCapture>>>,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

impl DisplayCaptureHub {
    pub fn new() -> Self {
        Self {
            streams: Mutex::new(HashMap::new()),
        }
    }

    /// Subscribes to a shared display capture stream, spawning a background capture+encode
    /// worker only on first subscriber.
    pub fn subscribe(
        &self,
        adapter: &Arc<dyn MediaAdapter>,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
        prefer_jpeg: bool,
        interval: Duration,
    ) -> Result<DisplayCaptureSubscription, S2Error> {
        let norm_monitor = monitor_key
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let interval_us = (interval.as_micros().min(u64::MAX as u128) as u64).max(8_000);
        let key = DisplayHubKey {
            monitor_key: norm_monitor.clone(),
            width: opts.width,
            mode: opts.mode,
            compression: opts.compression,
            prefer_jpeg,
            interval_us,
        };

        let mut guard = self
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|_, weak| {
            weak.upgrade()
                .is_some_and(|c| !c.stop.load(Ordering::Acquire) && c.tx.strong_count() > 0)
        });

        if let Some(existing) = guard.get(&key).and_then(Weak::upgrade)
            && let Some(tx) = existing.tx.upgrade()
            && let Some(rx) = {
                // Subscribe before checking retirement so a concurrent failure either
                // reaches this receiver or causes us to start a fresh session.
                let rx = tx.subscribe();
                (!existing.stop.load(Ordering::Acquire)).then_some(rx)
            }
        {
            return Ok(DisplayCaptureSubscription {
                _capture: existing,
                rx,
            });
        }

        let (tx, rx) = broadcast::channel::<Arc<Result<DisplayStreamPacket, S2Error>>>(32);
        let stop = Arc::new(AtomicBool::new(false));

        let worker_tx = tx;
        let tx = worker_tx.downgrade();
        let worker_stop = Arc::clone(&stop);
        let worker_adapter = Arc::clone(adapter);
        let worker_monitor = norm_monitor;

        let join_handle = std::thread::Builder::new()
            .name("s2-display-hub".to_owned())
            .spawn(move || {
                let mut tracker = ScreenPhysicsTracker::new();
                let mut session: Option<Box<dyn DisplayCaptureSession>> =
                    match worker_adapter.open_display_session(worker_monitor.as_deref(), opts) {
                        Some(Ok(sess)) => Some(sess),
                        Some(Err(_)) | None => None,
                    };
                let mut last_packet: Option<DisplayStreamPacket> = None;

                let target_interval = Duration::from_micros(interval_us);
                let paced = session
                    .as_mut()
                    .is_some_and(|s| s.start_paced(target_interval));
                let low_fps_mode = target_interval >= Duration::from_millis(100);
                let sleep_slice = Duration::from_millis(2);
                let mut next_deadline = Instant::now() + target_interval;

                while !worker_stop.load(Ordering::Relaxed) {
                    let frame_res: Result<Option<RawDisplayImage>, S2Error> =
                        if let Some(sess) = session.as_mut() {
                            match sess.capture_next() {
                                Ok(maybe_raw) => Ok(maybe_raw),
                                Err(_) => {
                                    // Drop degraded persistent session and fall back cleanly.
                                    session = None;
                                    worker_adapter
                                        .capture_display_screenshot(worker_monitor.as_deref(), opts)
                                        .map(Some)
                                }
                            }
                        } else {
                            worker_adapter
                                .capture_display_screenshot(worker_monitor.as_deref(), opts)
                                .map(Some)
                        };

                    if worker_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    match frame_res {
                        Ok(Some(raw)) => {
                            let packet = tracker.process_encoded(
                                worker_adapter.as_ref(),
                                &raw,
                                opts,
                                prefer_jpeg,
                                now_epoch_ms(),
                                false,
                            );
                            last_packet = Some(packet.clone());
                            let _ = worker_tx.send(Arc::new(Ok(packet)));
                        }
                        Ok(None) => {
                            if let Some(prev) = &last_packet {
                                // Zero-CPU / zero-encode reuse of the previous compressed payload.
                                let mut reused_frame = prev.frame.clone();
                                reused_frame.ts_ms = now_epoch_ms();
                                reused_frame.motion = 0.0;
                                reused_frame.changed_pct = 0.0;
                                let packet = DisplayStreamPacket {
                                    frame: reused_frame,
                                    raw_bytes: Arc::clone(&prev.raw_bytes),
                                };
                                let _ = worker_tx.send(Arc::new(Ok(packet)));
                            } else {
                                // Static desktop on first frame: fall back to stateless capture
                                // so subscribers receive an initial image immediately.
                                match worker_adapter
                                    .capture_display_screenshot(worker_monitor.as_deref(), opts)
                                {
                                    Ok(raw) => {
                                        let packet = tracker.process_encoded(
                                            worker_adapter.as_ref(),
                                            &raw,
                                            opts,
                                            prefer_jpeg,
                                            now_epoch_ms(),
                                            false,
                                        );
                                        last_packet = Some(packet.clone());
                                        let _ = worker_tx.send(Arc::new(Ok(packet)));
                                    }
                                    Err(err) => {
                                        worker_stop.store(true, Ordering::Release);
                                        let _ = worker_tx.send(Arc::new(Err(err)));
                                        break;
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            worker_stop.store(true, Ordering::Release);
                            let _ = worker_tx.send(Arc::new(Err(err)));
                            break;
                        }
                    }

                    if paced && session.is_some() {
                        continue;
                    }
                    // High-precision drift-free pacing loop in short slices so last-subscriber
                    // drop exits promptly while low-FPS streams stay near 0% CPU.
                    while !worker_stop.load(Ordering::Relaxed) {
                        let now = Instant::now();
                        if now >= next_deadline {
                            break;
                        }
                        let rem = next_deadline.saturating_duration_since(now);
                        if rem > sleep_slice {
                            std::thread::sleep(sleep_slice);
                        } else if low_fps_mode {
                            std::thread::sleep(Duration::from_millis(1));
                        } else {
                            std::thread::yield_now();
                        }
                    }

                    let after_wait = Instant::now();
                    let candidate = next_deadline + target_interval;
                    next_deadline = if candidate <= after_wait {
                        after_wait + target_interval
                    } else {
                        candidate
                    };
                }
            })
            .map_err(|e| {
                S2Error::Adapter(format!("failed to spawn display capture worker: {e}"))
            })?;

        let capture = Arc::new(ActiveDisplayCapture {
            tx,
            stop,
            _join: Mutex::new(Some(join_handle)),
        });
        guard.insert(key, Arc::downgrade(&capture));

        Ok(DisplayCaptureSubscription {
            _capture: capture,
            rx,
        })
    }

    /// Returns the number of currently active shared display capture workers.
    pub fn active_stream_count(&self) -> usize {
        let mut guard = self
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|_, weak| {
            weak.upgrade()
                .is_some_and(|c| !c.stop.load(Ordering::Acquire) && c.tx.strong_count() > 0)
        });
        guard.len()
    }
}
