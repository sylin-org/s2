use s2_spec::SystemEventRecord;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// Broadcast channel capacity for native OS-pushed Linux system events.
pub const EVENT_CHANNEL_CAPACITY: usize = 64;

static GLOBAL_EVENT_HUB: OnceLock<Arc<LinuxEventHub>> = OnceLock::new();

/// Parses a single line from `pactl subscribe` (PulseAudio / PipeWire `pipewire-pulse`)
/// into a canonical [`SystemEventRecord`].
///
/// Recognized events:
/// - `Event 'new' on sink|source|card #<n>` -> `category="audio.device"`, `event="connect"`
/// - `Event 'remove' on sink|source|card #<n>` -> `category="audio.device"`, `event="disconnect"`
/// - `Event 'change' on server #<n>` -> `category="audio.device"`, `event="default_changed"`
/// - `Event 'change' on sink|source|card #<n>` -> `category="audio.device"`, `event="changed"`
///
/// Noisy internal stream/client/module events (`sink-input`, `source-output`, `client`, `module`,
/// etc.) and malformed lines return `None`.
pub fn parse_pactl_subscribe_line(
    line: &str,
    seq: u64,
    ts_ms: u64,
) -> Option<SystemEventRecord> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("Event '")?;
    let (action, obj_and_id) = rest.split_once("' on ")?;
    let (object_raw, id_raw) = obj_and_id.trim().split_once(" #")?;

    let action = action.trim();
    let object = object_raw.trim();
    let id_str = id_raw.trim();
    if id_str.is_empty() || !id_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let (event, detail) = match (action, object) {
        ("new", "sink" | "source" | "card") => {
            ("connect", format!("Audio {object} #{id_str} connected"))
        }
        ("remove", "sink" | "source" | "card") => {
            ("disconnect", format!("Audio {object} #{id_str} disconnected"))
        }
        ("change", "server") => (
            "default_changed",
            "Audio server state or default device changed".to_owned(),
        ),
        ("change", "sink" | "source" | "card") => {
            ("changed", format!("Audio {object} #{id_str} state changed"))
        }
        _ => return None,
    };

    Some(SystemEventRecord {
        id: format!("ev-linux-{seq}"),
        ts_ms,
        category: "audio.device".to_owned(),
        event: event.to_owned(),
        target: format!("{object}#{id_str}"),
        detail,
        source: "linux/pactl".to_owned(),
    })
}

/// Returns `true` when `namespace` is backed by the audio device wake counter.
pub(crate) fn is_audio_namespace(namespace: &str) -> bool {
    let low = namespace.trim().to_ascii_lowercase();
    low == "system.audio"
        || low.starts_with("system.audio.")
        || low == "audio"
        || low.starts_with("audio.")
}

/// Lazy OS-pushed system event hub for Linux backed by a single `pactl subscribe` reader thread.
///
/// Initialized at most once via [`LinuxEventHub::global`] only when `subscribe_system_events` or
/// `wait_namespace_event` is invoked, incurring zero overhead for one-shot CLI queries.
pub struct LinuxEventHub {
    tx: broadcast::Sender<SystemEventRecord>,
    audio_wake: (Mutex<u64>, Condvar),
    seq: AtomicU64,
}

impl LinuxEventHub {
    /// Returns the process-wide lazy event hub, starting the Linux `pactl subscribe` listener
    /// once on first demand.
    pub fn global() -> &'static Arc<Self> {
        GLOBAL_EVENT_HUB.get_or_init(Self::start)
    }

    /// Creates an isolated event hub without spawning any OS background thread (useful in tests).
    pub fn new_detached() -> Arc<Self> {
        let (tx, _rx) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Arc::new(Self {
            tx,
            audio_wake: (Mutex::new(0), Condvar::new()),
            seq: AtomicU64::new(1),
        })
    }

    /// Creates an event hub and, on Linux when `pactl` is installed, spawns a single lightweight
    /// background thread streaming `pactl subscribe` output.
    pub fn start() -> Arc<Self> {
        let hub = Self::new_detached();
        #[cfg(target_os = "linux")]
        spawn_pactl_listener(Arc::clone(&hub));
        hub
    }

    /// Subscribes a new broadcast receiver to OS-pushed [`SystemEventRecord`] events.
    pub fn subscribe(&self) -> broadcast::Receiver<SystemEventRecord> {
        self.tx.subscribe()
    }

    /// Publishes an event to all subscribers and wakes any threads waiting on audio namespaces.
    pub fn publish(&self, record: SystemEventRecord) {
        let is_audio = record.category == "audio.device";
        let _ = self.tx.send(record);
        if is_audio {
            self.notify_audio_wake();
        }
    }

    /// Parses a raw `pactl subscribe` line, assigning the next monotonic sequence number, and
    /// publishes it if relevant.
    pub fn publish_pactl_line(&self, line: &str, ts_ms: u64) -> Option<SystemEventRecord> {
        let mut record = parse_pactl_subscribe_line(line, 0, ts_ms)?;
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        record.id = format!("ev-linux-{seq}");
        self.publish(record.clone());
        Some(record)
    }

    /// Blocks up to `timeout` waiting for an audio device change notification on `namespace`.
    ///
    /// Returns `true` if woken early by a native event, or `false` if `timeout` elapsed.
    pub fn wait_namespace_event(&self, namespace: &str, timeout: Duration) -> bool {
        if !is_audio_namespace(namespace) {
            std::thread::sleep(timeout);
            return false;
        }

        let (lock, cvar) = &self.audio_wake;
        let mut counter = match lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let start = *counter;
        let deadline = Instant::now() + timeout;

        while *counter == start {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next_guard, wait_res) = match cvar.wait_timeout(counter, remaining) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            counter = next_guard;
            if *counter != start {
                return true;
            }
            if wait_res.timed_out() {
                return false;
            }
        }

        true
    }

    fn notify_audio_wake(&self) {
        let (lock, cvar) = &self.audio_wake;
        let mut counter = match lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        *counter = counter.wrapping_add(1);
        cvar.notify_all();
    }
}

#[cfg(target_os = "linux")]
fn spawn_pactl_listener(hub: Arc<LinuxEventHub>) {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::time::{SystemTime, UNIX_EPOCH};

    if !crate::command::command_in_path("pactl") {
        return;
    }

    let _ = std::thread::Builder::new()
        .name("s2-linux-pactl-events".into())
        .spawn(move || {
            let Ok(mut child) = Command::new("pactl")
                .arg("subscribe")
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            else {
                return;
            };

            let Some(stdout) = child.stdout.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return;
            };

            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                let ts_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                hub.publish_pactl_line(&line, ts_ms);
            }

            let _ = child.wait();
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn parses_pactl_new_remove_and_change_on_sink_source_card_and_server() {
        let sink_new = parse_pactl_subscribe_line("Event 'new' on sink #42", 1, 1_700_000_000_001)
            .expect("sink new should parse");
        assert_eq!(sink_new.id, "ev-linux-1");
        assert_eq!(sink_new.ts_ms, 1_700_000_000_001);
        assert_eq!(sink_new.category, "audio.device");
        assert_eq!(sink_new.event, "connect");
        assert_eq!(sink_new.target, "sink#42");
        assert_eq!(sink_new.source, "linux/pactl");
        assert!(sink_new.detail.contains("sink #42"));

        let source_new =
            parse_pactl_subscribe_line("Event 'new' on source #18\n", 2, 1_700_000_000_002)
                .expect("source new should parse");
        assert_eq!(source_new.category, "audio.device");
        assert_eq!(source_new.event, "connect");
        assert_eq!(source_new.target, "source#18");
        assert_eq!(source_new.source, "linux/pactl");

        let card_new = parse_pactl_subscribe_line("Event 'new' on card #5", 3, 1_700_000_000_003)
            .expect("card new should parse");
        assert_eq!(card_new.category, "audio.device");
        assert_eq!(card_new.event, "connect");
        assert_eq!(card_new.target, "card#5");

        let sink_rm =
            parse_pactl_subscribe_line("Event 'remove' on sink #42", 4, 1_700_000_000_004)
                .expect("sink remove should parse");
        assert_eq!(sink_rm.category, "audio.device");
        assert_eq!(sink_rm.event, "disconnect");
        assert_eq!(sink_rm.target, "sink#42");

        let source_rm =
            parse_pactl_subscribe_line("Event 'remove' on source #18", 5, 1_700_000_000_005)
                .expect("source remove should parse");
        assert_eq!(source_rm.event, "disconnect");
        assert_eq!(source_rm.target, "source#18");

        let card_rm = parse_pactl_subscribe_line("Event 'remove' on card #5", 6, 1_700_000_000_006)
            .expect("card remove should parse");
        assert_eq!(card_rm.event, "disconnect");
        assert_eq!(card_rm.target, "card#5");

        let server_chg =
            parse_pactl_subscribe_line("Event 'change' on server #0", 7, 1_700_000_000_007)
                .expect("server change should parse");
        assert_eq!(server_chg.category, "audio.device");
        assert_eq!(server_chg.event, "default_changed");
        assert_eq!(server_chg.target, "server#0");
        assert_eq!(
            server_chg.detail,
            "Audio server state or default device changed"
        );
        assert_eq!(server_chg.source, "linux/pactl");

        let sink_chg =
            parse_pactl_subscribe_line("Event 'change' on sink #42", 8, 1_700_000_000_008)
                .expect("sink change should parse");
        assert_eq!(sink_chg.category, "audio.device");
        assert_eq!(sink_chg.event, "changed");
        assert_eq!(sink_chg.target, "sink#42");

        let source_chg =
            parse_pactl_subscribe_line("Event 'change' on source #18", 9, 1_700_000_000_009)
                .expect("source change should parse");
        assert_eq!(source_chg.category, "audio.device");
        assert_eq!(source_chg.event, "changed");
        assert_eq!(source_chg.target, "source#18");

        let card_chg =
            parse_pactl_subscribe_line("Event 'change' on card #5", 10, 1_700_000_000_010)
                .expect("card change should parse");
        assert_eq!(card_chg.event, "changed");
        assert_eq!(card_chg.target, "card#5");
    }

    #[test]
    fn ignores_noisy_and_malformed_pactl_lines() {
        let ignored = [
            "Event 'new' on sink-input #99",
            "Event 'change' on sink-input #99",
            "Event 'remove' on sink-input #99",
            "Event 'new' on source-output #12",
            "Event 'change' on source-output #12",
            "Event 'new' on client #7",
            "Event 'change' on client #7",
            "Event 'remove' on client #7",
            "Event 'new' on module #3",
            "Event 'remove' on module #3",
            "Event 'new' on sample-cache #1",
            "Event 'new' on server #0",
            "Event 'remove' on server #0",
            "",
            "   ",
            "Connection failure: Connection refused",
            "Event 'new' on sink",
            "Event 'new' on sink #",
            "Event 'new' on sink #abc",
            "Event 'new' on sink #42 extra",
            "Event 'unknown' on sink #42",
        ];

        for line in ignored {
            assert!(
                parse_pactl_subscribe_line(line, 1, 1234).is_none(),
                "expected None for line: {line:?}"
            );
        }
    }

    #[test]
    fn event_hub_broadcasts_events_and_wakes_condvar_under_20ms() {
        let hub = LinuxEventHub::new_detached();
        let mut rx1 = hub.subscribe();
        let mut rx2 = hub.subscribe();

        // Publish noisy line -> ignored, no broadcast and seq not consumed.
        assert!(hub.publish_pactl_line("Event 'new' on client #7", 100).is_none());
        assert!(rx1.try_recv().is_err());

        // Publish real line -> delivered to all subscribers with contiguous seq=1.
        let pushed = hub
            .publish_pactl_line("Event 'new' on sink #42", 200)
            .expect("sink connect should publish");
        assert_eq!(pushed.id, "ev-linux-1");
        assert_eq!(rx1.try_recv().unwrap(), pushed);
        assert_eq!(rx2.try_recv().unwrap(), pushed);

        // Condvar wake latency test on `system.audio.inventory`: must wake well under 20ms!
        let waiter_hub = Arc::clone(&hub);
        let ready = Arc::new((Mutex::new(false), Condvar::new()));
        let ready_waiter = Arc::clone(&ready);

        let waiter = thread::spawn(move || {
            {
                let (lock, cvar) = &*ready_waiter;
                let mut flag = lock.lock().unwrap();
                *flag = true;
                cvar.notify_one();
            }
            let woke = waiter_hub.wait_namespace_event(
                "system.audio.inventory",
                Duration::from_millis(500),
            );
            (woke, Instant::now())
        });

        // Wait until the waiter thread is launched, then give it a tiny moment to enter wait_timeout.
        {
            let (lock, cvar) = &*ready;
            let mut flag = lock.lock().unwrap();
            while !*flag {
                flag = cvar.wait(flag).unwrap();
            }
        }
        thread::sleep(Duration::from_millis(2));

        let fire_at = Instant::now();
        let ev2 = hub
            .publish_pactl_line("Event 'change' on server #0", 300)
            .expect("server change should publish");
        assert_eq!(ev2.id, "ev-linux-2");
        assert_eq!(ev2.event, "default_changed");

        let (woke, woke_at) = waiter.join().expect("waiter thread should join");
        let wake_latency = woke_at.saturating_duration_since(fire_at);
        assert!(woke, "wait_namespace_event must return true on audio event");
        assert!(
            wake_latency < Duration::from_millis(20),
            "expected condvar wake latency < 20ms, got {wake_latency:?}"
        );
        assert_eq!(rx1.try_recv().unwrap(), ev2);
        assert_eq!(rx2.try_recv().unwrap(), ev2);
    }

    #[test]
    fn event_hub_wait_times_out_cleanly_when_silent() {
        let hub = LinuxEventHub::new_detached();
        let start = Instant::now();
        let woke = hub.wait_namespace_event("system.audio.inventory", Duration::from_millis(15));
        assert!(!woke);
        assert!(start.elapsed() >= Duration::from_millis(10));
    }
}
