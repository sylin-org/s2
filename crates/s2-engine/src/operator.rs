//! Shared pure-Rust operator runtime helpers:
//! - [`WolCache`]: persistent local Wake-on-LAN registry (`~/.s2/wol-cache.json`) and UDP magic-packet sender.
//! - [`PowerActionScheduler`]: receipt-safe cancellable delay timer for `power.reboot`, `power.shutdown`, and `power.suspend`.
//!
//! Strictly `#![forbid(unsafe_code)]`, zero third-party dependencies beyond stdlib/serde.

use s2_spec::{
    PendingPowerAction, UpdateJobSnapshot, UpdateScope, WolCacheEntry, WolNicInfo,
    build_wol_magic_packet, format_mac_address, parse_mac_address,
};
use std::collections::BTreeMap;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Resolves the persistent WoL cache file path (`~/.s2/wol-cache.json`, or `S2_WOL_CACHE_PATH` in tests).
pub fn default_wol_cache_path() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("S2_WOL_CACHE_PATH") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    Some(s2_spec::directories::state().join("wol-cache.json"))
}

/// Thread-safe Wake-on-LAN cache persisted to `~/.s2/wol-cache.json` so offline fleet hosts
/// remain wakeable by hostname even after disappearing from mDNS.
pub struct WolCache {
    path: Option<PathBuf>,
    entries: Mutex<BTreeMap<String, WolCacheEntry>>,
}

impl WolCache {
    /// Empty, private cache. Never resolves the home directory or persists entries.
    pub fn in_memory() -> Self {
        Self::load_from_path(None)
    }

    /// Loads the persistent WoL cache from disk (if present and readable).
    pub fn load_default() -> Self {
        Self::load_from_path(default_wol_cache_path())
    }

    /// Loads (or initializes empty) a WoL cache backed by `path` (or memory-only if `None`).
    pub fn load_from_path(path: Option<PathBuf>) -> Self {
        let mut map = BTreeMap::new();
        if let Some(ref p) = path
            && let Ok(text) = fs::read_to_string(p)
            && let Ok(list) = serde_json::from_str::<Vec<WolCacheEntry>>(&text)
        {
            for entry in list {
                let key = normalize_wol_host_key(&entry.hostname);
                if !key.is_empty() {
                    map.insert(key, entry);
                }
            }
        }
        Self {
            path,
            entries: Mutex::new(map),
        }
    }

    /// A single eligible NIC is required. Never select by enumeration order.
    pub fn candidate(
        hostname: &str,
        os_family: Option<&str>,
        nics: &[WolNicInfo],
    ) -> Result<WolCacheEntry, String> {
        let mut eligible = nics
            .iter()
            .filter(|nic| nic.wol_enabled == Some(true) && nic.wol_capable != Some(false));
        let nic = eligible.next().ok_or("No enabled Wake-on-LAN interface")?;
        if eligible.next().is_some() {
            return Err("Multiple enabled interfaces are ambiguous".into());
        }
        let bytes = parse_mac_address(&nic.mac).map_err(|e| e.to_string())?;
        if bytes == [0; 6]
            || bytes[0] & 1 != 0
            || nic.interface.trim().is_empty()
            || normalize_wol_host_key(hostname).is_empty()
        {
            return Err("Invalid Wake-on-LAN identity".into());
        }
        if let Some(ip) = &nic.ipv4_broadcast
            && ip.parse::<std::net::Ipv4Addr>().is_err()
        {
            return Err("Invalid broadcast address".into());
        }
        Ok(WolCacheEntry {
            hostname: hostname.trim().to_owned(),
            mac: format_mac_address(bytes),
            broadcast_ip: nic.ipv4_broadcast.clone(),
            interface: Some(nic.interface.clone()),
            os_family: os_family.map(ToOwned::to_owned),
            wol_enabled: nic.wol_enabled,
            last_seen_ms: now_epoch_ms(),
        })
    }

    pub fn record_host_nics(
        &self,
        hostname: &str,
        os_family: Option<&str>,
        nics: &[WolNicInfo],
    ) -> Result<(), String> {
        self.upsert(Self::candidate(hostname, os_family, nics)?)
    }

    pub(crate) fn upsert(&self, entry: WolCacheEntry) -> Result<(), String> {
        let key = normalize_wol_host_key(&entry.hostname);
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(previous) = guard.get(&key)
            && !previous.hostname.eq_ignore_ascii_case(&entry.hostname)
        {
            return Err("A different hostname already owns this cache alias".into());
        }
        let mut next = guard.clone();
        next.insert(key, entry);
        if let Some(path) = &self.path {
            let data = serde_json::to_vec_pretty(&next.values().collect::<Vec<_>>())
                .map_err(|e| e.to_string())?;
            s2_spec::replace_private_file(path, &data)?;
        }
        *guard = next;
        Ok(())
    }

    /// Looks up a cached host by exact hostname (case-insensitive, stripping `.local` / `.internal`).
    pub fn lookup_hostname(&self, target: &str) -> Option<WolCacheEntry> {
        let norm = normalize_wol_host_key(target);
        let guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.get(&norm).cloned()
    }

    /// Returns all cached Wake-on-LAN host entries sorted by hostname.
    pub fn list(&self) -> Vec<WolCacheEntry> {
        let guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.values().cloned().collect()
    }
}

pub(crate) fn normalize_wol_host_key(raw: &str) -> String {
    let low = raw.trim().to_ascii_lowercase();
    low.strip_suffix(".local")
        .or_else(|| low.strip_suffix(".internal"))
        .unwrap_or(&low)
        .to_owned()
}

/// Sends a standard 102-byte UDP Wake-on-LAN magic packet for `mac` to `255.255.255.255:9`
/// and (when provided) the directed IPv4 subnet broadcast `<broadcast_ip>:9`.
///
/// Returns the list of destination socket addresses successfully transmitted to.
pub fn send_wol_magic_packet(
    mac: [u8; 6],
    broadcast_ip: Option<&str>,
) -> Result<Vec<String>, String> {
    let packet = build_wol_magic_packet(mac);
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .map_err(|e| format!("failed to bind UDP socket for Wake-on-LAN: {e}"))?;
    socket
        .set_broadcast(true)
        .map_err(|e| format!("failed to enable SO_BROADCAST on Wake-on-LAN socket: {e}"))?;

    let mut targets: Vec<SocketAddr> = Vec::with_capacity(2);
    if let Some(ip_str) = broadcast_ip
        && let Ok(ipv4) = ip_str.trim().parse::<Ipv4Addr>()
        && ipv4 != Ipv4Addr::BROADCAST
    {
        targets.push(SocketAddr::from((ipv4, 9)));
    }
    targets.push(SocketAddr::from((Ipv4Addr::BROADCAST, 9)));

    let mut sent = Vec::new();
    let mut last_err: Option<String> = None;
    for dest in targets {
        match socket.send_to(&packet, dest) {
            Ok(_) => sent.push(dest.to_string()),
            Err(e) => last_err = Some(format!("{dest}: {e}")),
        }
    }

    if sent.is_empty() {
        Err(format!(
            "failed to send Wake-on-LAN magic packet: {}",
            last_err.unwrap_or_else(|| "unknown socket error".into())
        ))
    } else {
        Ok(sent)
    }
}

struct ActiveSchedule {
    info: PendingPowerAction,
    cancelled: Arc<AtomicBool>,
}

pub type NativeAbort<'a> = (&'a str, fn() -> bool);

#[derive(Default)]
struct PowerQueue {
    pending: Option<ActiveSchedule>,
    last: Option<(Arc<AtomicBool>, s2_spec::PowerDispatch)>,
}

impl PowerQueue {
    fn claim(&mut self, request: PendingPowerAction, token: Arc<AtomicBool>) {
        self.last = Some((
            token,
            s2_spec::PowerDispatch {
                request,
                state: "dispatching".into(),
                error: None,
            },
        ));
    }
}

/// In-process cancellable timer for delayed power actions (`reboot`, `shutdown`, `suspend`).
///
/// Foreground owners wait for native dispatch. A service owns its cancellable queue.
#[derive(Default)]
pub struct PowerActionScheduler {
    foreground: bool,
    active: Arc<Mutex<PowerQueue>>,
}

impl PowerActionScheduler {
    pub fn foreground() -> Self {
        Self {
            foreground: true,
            ..Self::default()
        }
    }
    pub fn waits_for_dispatch(&self, delay_secs: u64) -> bool {
        self.foreground || delay_secs == 0
    }
    pub fn description(&self, action: &PendingPowerAction) -> String {
        if self.waits_for_dispatch(action.delay_secs) {
            format!("Native {} request dispatched.", action.action)
        } else {
            format!(
                "Scheduled {} in {}s on this service. Send power.cancel to the same service before dispatch.",
                action.action, action.delay_secs
            )
        }
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the currently scheduled pending power action, if any.
    pub fn pending(&self) -> Option<PendingPowerAction> {
        let guard = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.pending.as_ref().map(|s| s.info.clone())
    }

    pub fn last_dispatch(&self) -> Option<s2_spec::PowerDispatch> {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last
            .as_ref()
            .map(|(_, d)| d.clone())
    }

    fn dispatch(
        queue: &Mutex<PowerQueue>,
        token: &Arc<AtomicBool>,
        execute: impl FnOnce() -> Result<(), crate::S2Error>,
    ) -> Result<(), crate::S2Error> {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(execute))
            .unwrap_or_else(|_| Err(crate::S2Error::Adapter("Power dispatch panicked".into())));
        let mut slot = queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((id, last)) = &mut slot.last
            && Arc::ptr_eq(id, token)
        {
            last.state = if result.is_ok() {
                "dispatched"
            } else {
                "failed"
            }
            .into();
            last.error = result.as_ref().err().map(ToString::to_string);
        }
        result
    }

    /// Local cancellation never touches an operating system countdown.
    pub fn cancel_request(
        &self,
        backend: &str,
        elevated: bool,
        dry_run: bool,
        native: Option<NativeAbort<'_>>,
    ) -> Result<s2_spec::NamespaceReceipt, crate::S2Error> {
        if !dry_run && !elevated {
            return Err(crate::S2Error::Adapter(
                "elevation required to cancel power actions".into(),
            ));
        }
        let local = native.is_none();
        let previous = if local && !dry_run {
            self.cancel()
        } else {
            self.pending()
        };
        let command = native
            .as_ref()
            .map_or("cancel local S2 timer", |(action, _)| *action);
        let (outcome, message) = if dry_run {
            ("planned_dry_run", format!("Would request {command}"))
        } else if let Some((_, abort)) = native {
            if abort() {
                ("applied", "OS accepted shutdown abort".into())
            } else {
                ("failed", "OS shutdown abort was not confirmed".into())
            }
        } else if previous.is_some() {
            ("applied", "Cancelled this service's pending timer".into())
        } else {
            ("no_op", "No local timer was pending".into())
        };
        Ok(s2_spec::NamespaceReceipt {
            namespace: "system.power.cancel".into(),
            verb: "run".into(),
            dry_run,
            outcome: outcome.into(),
            message,
            backend: backend.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: previous.map(|p| serde_json::json!(p)),
            current: Some(
                serde_json::json!({"scope":if local{"local"}else{"os"},"cancelled":outcome=="applied"}),
            ),
            native_action: Some(command.into()),
            inspect_cmd: Some("s2 get power".into()),
        })
    }

    /// Schedules `execute` to run after `delay_secs` on a detached background thread.
    /// Any previously pending action is automatically cancelled and replaced.
    pub fn schedule<F>(
        &self,
        action: impl Into<String>,
        delay_secs: u64,
        native_action: impl Into<String>,
        execute: F,
    ) -> Result<PendingPowerAction, crate::S2Error>
    where
        F: FnOnce() -> Result<(), crate::S2Error> + Send + 'static,
    {
        let now = now_epoch_ms();
        let info = PendingPowerAction {
            action: action.into(),
            scheduled_at_ms: now,
            executes_at_ms: now.saturating_add(delay_secs.saturating_mul(1000)),
            delay_secs,
            native_action: native_action.into(),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let active = Arc::clone(&self.active);
        let mut guard = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.waits_for_dispatch(delay_secs) {
            if let Some(prev) = guard.pending.take() {
                prev.cancelled.store(true, Ordering::Release);
            }
            guard.claim(info.clone(), cancel.clone());
            drop(guard);
            if delay_secs > 0 {
                std::thread::sleep(Duration::from_secs(delay_secs));
            }
            Self::dispatch(&active, &cancel, execute)?;
        } else {
            let flag = cancel.clone();
            // Keep the lock until enrollment succeeds so a failed spawn cannot displace a pending action.
            std::thread::Builder::new()
                .name(format!("s2-power-{}", info.action))
                .spawn(move || {
                    let mut remaining = Duration::from_secs(delay_secs);
                    while !remaining.is_zero() {
                        if flag.load(Ordering::Acquire) {
                            return;
                        }
                        let step = remaining.min(Duration::from_millis(200));
                        std::thread::sleep(step);
                        remaining -= step;
                    }
                    let mut slot = active
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if !slot
                        .pending
                        .as_ref()
                        .is_some_and(|cur| Arc::ptr_eq(&cur.cancelled, &flag))
                    {
                        return;
                    }
                    let current = slot.pending.take().expect("checked identity");
                    slot.claim(current.info, flag.clone());
                    drop(slot);
                    let _ = Self::dispatch(&active, &flag, execute);
                })
                .map_err(|err| {
                    crate::S2Error::Adapter(format!("Cannot schedule power action. {err}"))
                })?;
            if let Some(prev) = guard.pending.replace(ActiveSchedule {
                info: info.clone(),
                cancelled: cancel,
            }) {
                prev.cancelled.store(true, Ordering::Release);
            }
        }
        Ok(info)
    }

    /// Keep the enclosing update job active through the cancellable delay.
    /// Dropping the timer closure (cancel or replacement) wakes its owner.
    pub fn schedule_and_wait(
        &self,
        action: &str,
        delay_secs: u64,
        native_action: impl Into<String>,
        execute: impl FnOnce() -> Result<(), crate::S2Error> + Send + 'static,
    ) -> Result<(), crate::S2Error> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.schedule(action, delay_secs, native_action, move || {
            let result = execute();
            let _ = tx.send(result.as_ref().map(|_| ()).map_err(ToString::to_string));
            result
        })?;
        rx.recv()
            .map_err(|_| {
                crate::S2Error::Adapter("Power timer cancelled, replaced or interrupted".into())
            })?
            .map_err(crate::S2Error::Adapter)
    }

    /// Cancels any pending scheduled power action and returns it if one was active.
    pub fn cancel(&self) -> Option<PendingPowerAction> {
        let mut guard = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = guard.pending.take()?;
        prev.cancelled.store(true, Ordering::Release);
        Some(prev.info)
    }
}

/// Handle passed to an asynchronous update worker thread so it can stream structured phase,
/// progress percentage, and bounded log lines back into [`UpdateJobManager`].
#[derive(Clone)]
pub struct UpdateJobHandle {
    state: Arc<Mutex<UpdateJobSnapshot>>,
}

impl UpdateJobHandle {
    fn snapshot(&self) -> UpdateJobSnapshot {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    // The first terminal result seals the generation, including progress and logs.
    fn update(&self, change: impl FnOnce(&mut UpdateJobSnapshot)) {
        let mut job = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if job.finished_at_ms.is_none() {
            job.updated_at_ms = now_epoch_ms();
            change(&mut job);
        }
    }

    /// Publishes progress without allowing a producer to manufacture terminal state.
    pub fn set_phase(&self, state: &str, phase: impl Into<String>, progress_pct: Option<u8>) {
        if !matches!(state, "checking" | "downloading" | "applying") {
            return;
        }
        let phase = phase.into();
        self.update(|job| {
            job.state = state.to_owned();
            job.phase = phase;
            if let Some(pct) = progress_pct {
                job.progress_pct = Some(pct.min(100));
            }
        });
    }

    /// Retain the most recent 25 nonempty log messages.
    pub fn push_log(&self, line: impl Into<String>) {
        let text = line.into();
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            self.update(|job| {
                if job.log_tail.len() == 25 {
                    job.log_tail.remove(0);
                }
                job.log_tail
                    .push(trimmed[..trimmed.floor_char_boundary(2048)].to_owned());
            });
        }
    }

    /// Stream output to the bounded progress tail. Keep the byte and line
    /// budgets independent so a newline-free manager cannot grow the tail.
    pub fn run_command(
        &self,
        command: std::process::Command,
        timeout: Duration,
    ) -> Result<(std::process::ExitStatus, Option<String>), String> {
        let mut last_error = None;
        let mut partial = [Vec::new(), Vec::new()];
        let mut emit = |err: bool, bytes: &[u8]| {
            let line = String::from_utf8_lossy(bytes);
            let line = line.trim();
            if !line.is_empty() {
                if err {
                    last_error = Some(line.to_owned());
                }
                self.push_log(line);
            }
        };
        let out = crate::finite::unix_capture(
            command,
            crate::finite::Limits {
                timeout,
                stdout: 0,
                stderr: 0,
            },
            |err, bytes| {
                let pending = &mut partial[usize::from(err)];
                for fragment in bytes.split_inclusive(|b| *b == b'\n') {
                    let keep = fragment.len().min(2048 - pending.len());
                    pending.extend_from_slice(&fragment[..keep]);
                    if fragment.ends_with(b"\n") {
                        emit(err, pending);
                        pending.clear();
                    }
                }
            },
        )
        .map_err(|e| e.to_string())?;
        for (i, pending) in partial.iter().enumerate() {
            emit(i == 1, pending);
        }
        Ok((out.status, last_error))
    }

    pub(crate) fn require_reboot(&self) {
        self.update(|job| job.reboot_required = true);
    }

    /// Marks the job as completed successfully.
    pub(crate) fn finish_ok(&self, phase: impl Into<String>, reboot_required: bool) {
        let phase = phase.into();
        self.update(|job| {
            job.state = if reboot_required {
                "reboot_required"
            } else {
                "completed"
            }
            .into();
            job.phase = phase;
            job.progress_pct = Some(100);
            job.reboot_required = reboot_required;
            job.finished_at_ms = Some(job.updated_at_ms);
        });
    }

    /// The native service accepted dispatch but supplied no installation proof.
    pub(crate) fn finish_incomplete(&self, reason: &str) {
        self.finish_unverified("incomplete", reason.into());
    }

    /// Marks the job as failed with a structured error message.
    pub(crate) fn finish_err(&self, error: impl Into<String>) {
        self.finish_unverified("failed", error.into());
    }

    fn finish_unverified(&self, state: &str, err_str: String) {
        self.update(|job| {
            job.state = state.into();
            job.phase = format!("Update {state}");
            job.error = Some(err_str);
            job.finished_at_ms = Some(job.updated_at_ms);
        });
    }
}

/// Single-flight asynchronous whole-machine update job manager (`system.update.install`).
///
/// Prevents overlapping package/firmware managers from colliding on locks, keeps HTTP responses
/// immediate (<5ms), and feeds live state into `GET /api/v1/s2?c=get%20system.update` & `s2 watch update`.
#[derive(Default)]
pub struct UpdateJobManager {
    foreground: bool,
    current: Mutex<Option<UpdateJobHandle>>,
    running: Arc<AtomicBool>,
    seq: AtomicU64,
}

impl UpdateJobManager {
    pub fn foreground() -> Self {
        Self {
            foreground: true,
            ..Self::default()
        }
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if an update job is currently executing.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// Returns the active or most-recent [`UpdateJobSnapshot`], if any.
    pub fn snapshot(&self) -> Option<UpdateJobSnapshot> {
        self.current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(UpdateJobHandle::snapshot)
    }

    /// Report the job returned by this enrollment, never a subsequent manager snapshot.
    pub(crate) fn enrollment_receipt(
        result: Result<UpdateJobSnapshot, Box<UpdateJobSnapshot>>,
        backend: impl Into<String>,
        elevation_required: bool,
        native_action: String,
        elapsed_ms: u64,
    ) -> s2_spec::NamespaceReceipt {
        let busy = result.is_err();
        let job = result.unwrap_or_else(|active| *active);
        let (outcome, message) = if busy {
            (
                "already_running",
                format!(
                    "Update {} is already running. No new job was started.",
                    job.job_id
                ),
            )
        } else if let Some(failure) = job.failure_outcome() {
            let reason = job.error.as_deref().unwrap_or(&job.phase);
            (
                failure,
                format!("Update {} {failure}. {reason}", job.job_id),
            )
        } else if job.finished_at_ms.is_none() {
            (
                "started",
                format!(
                    "Started update {}. Follow it with s2 watch update.",
                    job.job_id
                ),
            )
        } else if job.reboot_required {
            ("applied_pending_reboot", job.phase.clone())
        } else {
            ("applied", job.phase.clone())
        };
        let current = serde_json::json!(job);
        s2_spec::NamespaceReceipt {
            namespace: "system.update.install".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: outcome.into(),
            backend: backend.into(),
            elevation_required,
            elapsed_ms,
            previous: busy.then(|| current.clone()),
            current: Some(current),
            message,
            native_action: Some(native_action),
            inspect_cmd: Some("s2 watch update".into()),
        }
    }

    /// Starts a single-flight background update worker. Returns `Err(Box<active_job>)` if a job
    /// is already running.
    pub(crate) fn start_job<F>(
        &self,
        scope: UpdateScope,
        initial_phase: impl Into<String>,
        worker: F,
    ) -> Result<UpdateJobSnapshot, Box<UpdateJobSnapshot>>
    where
        F: FnOnce(UpdateJobHandle) + Send + 'static,
    {
        // Publish identity and reserve execution under the same lock. Each generation
        // owns its own snapshot, so even retained handles cannot reach a successor.
        let phase = initial_phase.into();
        let mut current = self
            .current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_running() {
            return Err(Box::new(
                current.as_ref().expect("active job published").snapshot(),
            ));
        }

        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let now = now_epoch_ms();
        let snap = UpdateJobSnapshot {
            job_id: format!("upd-{now}-{seq}"),
            scope: scope.as_str().into(),
            state: "checking".into(),
            phase,
            started_at_ms: now,
            updated_at_ms: now,
            finished_at_ms: None,
            progress_pct: Some(5),
            reboot_required: false,
            log_tail: Vec::new(),
            error: None,
        };
        let handle = UpdateJobHandle {
            state: Arc::new(Mutex::new(snap.clone())),
        };
        *current = Some(handle.clone());
        self.running.store(true, Ordering::Release);
        drop(current);
        let running = self.running.clone();
        let fallback = handle.clone();
        let run = move || {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker(handle.clone())));
            if result.is_err() {
                handle.finish_err("Update worker panicked unexpectedly");
            } else {
                // Idempotent once the worker has published a terminal outcome.
                handle.finish_err("Update worker returned without reporting completion");
            }
            running.store(false, Ordering::Release);
        };
        if self.foreground {
            run();
            return Ok(fallback.snapshot());
        }
        if let Err(error) = std::thread::Builder::new()
            .name(format!("s2-update-{seq}"))
            .spawn(run)
        {
            fallback.finish_err(format!("Cannot start update worker. {error}"));
            let failed = fallback.snapshot();
            self.running.store(false, Ordering::Release);
            return Ok(failed);
        }
        Ok(snap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_cache_rejects_ambiguous_aliases_and_failed_saves() {
        let nic = WolNicInfo {
            interface: "eth0".into(),
            mac: "02:00:00:00:00:01".into(),
            ipv4_broadcast: None,
            wol_capable: Some(true),
            wol_enabled: Some(true),
            detail: None,
        };
        let mut other = nic.clone();
        other.interface = "eth1".into();
        other.mac = "02:00:00:00:00:02".into();
        let cache = WolCache::load_from_path(None);
        assert!(
            cache
                .record_host_nics("node", None, &[nic.clone(), other.clone()])
                .is_err()
        );
        cache
            .record_host_nics("node", None, std::slice::from_ref(&nic))
            .unwrap();
        assert!(
            cache
                .record_host_nics("node.local", None, &[other])
                .is_err()
        );
        assert_eq!(cache.lookup_hostname("node").unwrap().mac, nic.mac);

        let tmp = crate::test_support::unique_path("blocked-cache");
        fs::write(&tmp, "regular file").unwrap();
        let blocked = WolCache::load_from_path(Some(tmp.join("cache.json")));
        assert!(blocked.record_host_nics("node", None, &[nic]).is_err());
        assert!(blocked.list().is_empty());
        fs::remove_file(tmp).unwrap();
    }

    #[test]
    fn wol_cache_persists_and_resolves_hostnames() {
        let tmp = crate::test_support::unique_path("wol-cache-test.json");

        let cache = WolCache::load_from_path(Some(tmp.clone()));
        cache
            .record_host_nics(
                "office-laptop",
                Some("linux"),
                &[
                    WolNicInfo {
                        interface: "enp1s0".into(),
                        mac: "AA:BB:CC:DD:EE:01".into(),
                        ipv4_broadcast: Some("192.168.1.255".into()),
                        wol_capable: Some(true),
                        wol_enabled: Some(true),
                        detail: None,
                    },
                    WolNicInfo {
                        interface: "wlan0".into(),
                        mac: "AA:BB:CC:DD:EE:02".into(),
                        ipv4_broadcast: None,
                        wol_capable: Some(false),
                        wol_enabled: Some(false),
                        detail: None,
                    },
                ],
            )
            .unwrap();

        let reloaded = WolCache::load_from_path(Some(tmp.clone()));
        let found = reloaded
            .lookup_hostname("OFFICE-LAPTOP.local")
            .expect("cached wol entry");
        assert_eq!(found.mac, "aa:bb:cc:dd:ee:01");
        assert_eq!(found.broadcast_ip.as_deref(), Some("192.168.1.255"));
        assert_eq!(found.wol_enabled, Some(true));

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn local_cancellation_is_distinct_from_native_abort_and_dispatch_claim() {
        let s = PowerActionScheduler::new();
        s.schedule("shutdown", 60, "later", || panic!("replaced"))
            .unwrap();
        let preview = s
            .cancel_request("test", true, true, Some(("abort", || panic!("preview"))))
            .unwrap();
        assert!(preview.dry_run);
        let failed = s
            .cancel_request("test", true, false, Some(("abort", || false)))
            .unwrap();
        assert_eq!(failed.outcome, "failed");
        assert!(s.pending().is_some());
        let result = s.schedule("suspend", 0, "now", || {
            Err(crate::S2Error::Adapter("rejected".into()))
        });
        assert!(result.is_err());
        assert!(s.cancel().is_none());
        let last = s.last_dispatch().unwrap();
        assert_eq!(last.state, "failed");
        assert_eq!(last.request.action, "suspend");
        s.schedule("reboot", 0, "now", || Ok(())).unwrap();
        assert_eq!(s.last_dispatch().unwrap().state, "dispatched");
    }

    #[test]
    fn update_timer_waits_for_dispatch_or_cancellation() {
        let scheduler = Arc::new(PowerActionScheduler::new());
        let s = scheduler.clone();
        let job = std::thread::spawn(move || {
            s.schedule_and_wait("reboot", 60, "test", || {
                panic!("cancelled timer dispatched")
            })
        });
        let start = std::time::Instant::now();
        while scheduler.pending().is_none() {
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::yield_now();
        }
        assert!(!job.is_finished());
        scheduler.cancel().unwrap();
        assert!(job.join().unwrap().is_err());
        assert!(
            scheduler
                .schedule_and_wait("reboot", 0, "test", || Err(crate::S2Error::Adapter(
                    "native failure".into()
                )))
                .is_err()
        );
        assert_eq!(scheduler.last_dispatch().unwrap().state, "failed");
    }

    #[test]
    fn power_scheduler_cancels_before_execution() {
        let scheduler = PowerActionScheduler::new();
        let fired = Arc::new(AtomicBool::new(false));
        let fired_ref = Arc::clone(&fired);

        let scheduled = scheduler
            .schedule("reboot", 5, "systemctl reboot", move || {
                fired_ref.store(true, Ordering::Release);
                Ok(())
            })
            .unwrap();
        assert_eq!(scheduled.action, "reboot");
        assert!(scheduler.pending().is_some());

        let cancelled = scheduler.cancel().expect("should cancel active action");
        assert_eq!(cancelled.action, "reboot");
        assert!(scheduler.pending().is_none());

        std::thread::sleep(Duration::from_millis(250));
        assert!(!fired.load(Ordering::Acquire));
    }
}

#[test]
fn contract_completed_update_ignores_stale_handles() {
    let manager = UpdateJobManager::foreground();
    let (tx, rx) = std::sync::mpsc::channel();
    let a = manager
        .start_job(UpdateScope::All, "A", move |h| {
            h.finish_ok("done", false);
            tx.send(h).unwrap();
        })
        .unwrap();
    let old = rx.recv().unwrap();
    old.push_log("late");
    assert!(manager.snapshot().unwrap().log_tail.is_empty());
    let b = manager
        .start_job(UpdateScope::All, "B", |h| h.finish_ok("B done", false))
        .unwrap();
    assert_ne!(a.job_id, b.job_id);
    old.set_phase("checking", "late", Some(3));
    old.finish_err("late");
    let current = manager.snapshot().unwrap();
    assert_eq!(current.job_id, b.job_id);
    assert_eq!(current.state, "completed");
    assert_eq!(current.phase, "B done");
}

#[test]
fn contract_busy_and_incomplete_updates_never_report_started() {
    let manager = Arc::new(UpdateJobManager::foreground());
    let busy = manager.clone();
    let receipt =
        |result| UpdateJobManager::enrollment_receipt(result, "fixture", true, "test".into(), 0);
    let result = manager.start_job(UpdateScope::All, "A", move |handle| {
        let rejected = busy.start_job(UpdateScope::All, "B", |_| panic!("overlap"));
        assert_eq!(
            rejected.as_ref().unwrap_err().job_id,
            busy.snapshot().unwrap().job_id
        );
        let conflict = receipt(rejected);
        assert_eq!(conflict.outcome, "already_running");
        assert!(crate::S2Response::NamespaceReceipt(conflict).action_failed());
        handle.finish_incomplete("no proof");
    });
    let incomplete = receipt(result);
    assert_eq!(incomplete.outcome, "incomplete");
    assert!(crate::S2Response::NamespaceReceipt(incomplete).action_failed());
}

#[test]
fn contract_update_failure_seals_the_generation_and_admits_recovery() {
    let manager = UpdateJobManager::foreground();
    for panic_worker in [true, false] {
        let failed = manager
            .start_job(UpdateScope::All, "check", move |h| {
                h.set_phase("completed", "bogus", Some(100));
                if panic_worker {
                    panic!("fixture fault");
                }
            })
            .unwrap();
        assert_eq!(failed.failure_outcome(), Some("failed"));
        assert!(!manager.is_running());
    }
    let done = manager
        .start_job(UpdateScope::All, "recover", |h| h.finish_ok("done", true))
        .unwrap();
    assert_eq!(done.state, "reboot_required");
    assert!(done.failure_outcome().is_none());
}
