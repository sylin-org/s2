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
                let key = entry.hostname.trim().to_ascii_lowercase();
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

    /// Records or updates a host's Wake-on-LAN entry from an observed NIC list.
    /// Prefers an interface with `wol_enabled == Some(true)`, then `wol_capable == Some(true)`,
    /// then the first valid non-loopback NIC MAC.
    pub fn record_host_nics(&self, hostname: &str, os_family: Option<&str>, nics: &[WolNicInfo]) {
        let host = hostname.trim();
        if host.is_empty() || nics.is_empty() {
            return;
        }
        let chosen = nics
            .iter()
            .find(|n| n.wol_enabled == Some(true) && parse_mac_address(&n.mac).is_ok())
            .or_else(|| {
                nics.iter()
                    .find(|n| n.wol_capable == Some(true) && parse_mac_address(&n.mac).is_ok())
            })
            .or_else(|| nics.iter().find(|n| parse_mac_address(&n.mac).is_ok()));

        let Some(nic) = chosen else {
            return;
        };
        let Ok(mac_bytes) = parse_mac_address(&nic.mac) else {
            return;
        };

        self.upsert(WolCacheEntry {
            hostname: host.to_owned(),
            mac: format_mac_address(mac_bytes),
            broadcast_ip: nic.ipv4_broadcast.clone(),
            interface: Some(nic.interface.clone()),
            os_family: os_family.map(ToOwned::to_owned),
            wol_enabled: nic.wol_enabled,
            last_seen_ms: now_epoch_ms(),
        });
    }

    /// Inserts or updates a single [`WolCacheEntry`] and persists best-effort to disk.
    pub fn upsert(&self, entry: WolCacheEntry) {
        let key = entry.hostname.trim().to_ascii_lowercase();
        if key.is_empty() {
            return;
        }
        let snapshot = {
            let mut guard = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.insert(key, entry);
            guard.values().cloned().collect::<Vec<_>>()
        };
        self.persist_best_effort(&snapshot);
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

    fn persist_best_effort(&self, entries: &[WolCacheEntry]) {
        let Some(ref path) = self.path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(entries) {
            let _ = fs::write(path, json);
        }
    }
}

fn normalize_wol_host_key(raw: &str) -> String {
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

/// In-process cancellable timer for delayed power actions (`reboot`, `shutdown`, `suspend`).
///
/// Foreground owners wait for native dispatch. A service owns its cancellable queue.
#[derive(Default)]
pub struct PowerActionScheduler {
    foreground: bool,
    active: Arc<Mutex<Option<ActiveSchedule>>>,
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
        guard.as_ref().map(|s| s.info.clone())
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
            if let Some(prev) = guard.take() {
                prev.cancelled.store(true, Ordering::Release);
            }
            drop(guard);
            if delay_secs > 0 {
                std::thread::sleep(Duration::from_secs(delay_secs));
            }
            execute()?;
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
                        .as_ref()
                        .is_some_and(|cur| Arc::ptr_eq(&cur.cancelled, &flag))
                    {
                        return;
                    }
                    *slot = None;
                    drop(slot);
                    if let Err(error) = execute() {
                        eprintln!("Scheduled power dispatch failed. {error}");
                    }
                })
                .map_err(|err| {
                    crate::S2Error::Adapter(format!("Cannot schedule power action. {err}"))
                })?;
            if let Some(prev) = guard.replace(ActiveSchedule {
                info: info.clone(),
                cancelled: cancel,
            }) {
                prev.cancelled.store(true, Ordering::Release);
            }
        }
        Ok(info)
    }

    /// Cancels any pending scheduled power action and returns it if one was active.
    pub fn cancel(&self) -> Option<PendingPowerAction> {
        let mut guard = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = guard.take()?;
        prev.cancelled.store(true, Ordering::Release);
        Some(prev.info)
    }
}

/// Handle passed to an asynchronous update worker thread so it can stream structured phase,
/// progress percentage, and bounded log lines back into [`UpdateJobManager`].
#[derive(Clone)]
pub struct UpdateJobHandle {
    state: Arc<Mutex<Option<UpdateJobSnapshot>>>,
}

impl UpdateJobHandle {
    /// Updates the job's current state (`checking` | `downloading` | `applying`), human phase,
    /// and optional completion percentage (`0..=100`).
    pub fn set_phase(&self, state: &str, phase: impl Into<String>, progress_pct: Option<u8>) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(job) = guard.as_mut() {
            job.state = state.to_owned();
            job.phase = phase.into();
            job.updated_at_ms = now_epoch_ms();
            if let Some(pct) = progress_pct {
                job.progress_pct = Some(pct.min(100));
            }
        }
    }

    /// Appends a bounded log line (retaining the most recent 25 lines) to the active job snapshot.
    pub fn push_log(&self, line: impl Into<String>) {
        let text = line.into();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(job) = guard.as_mut() {
            job.log_tail.push(trimmed.to_owned());
            if job.log_tail.len() > 25 {
                let overflow = job.log_tail.len() - 25;
                job.log_tail.drain(0..overflow);
            }
            job.updated_at_ms = now_epoch_ms();
        }
    }

    /// Marks the job as completed successfully.
    pub fn finish_ok(&self, phase: impl Into<String>, reboot_required: bool) {
        let now = now_epoch_ms();
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(job) = guard.as_mut() {
                job.state = if reboot_required {
                    "reboot_required".into()
                } else {
                    "completed".into()
                };
                job.phase = phase.into();
                job.progress_pct = Some(100);
                job.reboot_required = reboot_required;
                job.updated_at_ms = now;
                job.finished_at_ms = Some(now);
            }
        }
    }

    /// Marks the job as failed with a structured error message.
    pub fn finish_err(&self, error: impl Into<String>) {
        let err_str = error.into();
        let now = now_epoch_ms();
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(job) = guard.as_mut() {
                job.state = "failed".into();
                job.phase = "Update failed".into();
                job.error = Some(err_str);
                job.updated_at_ms = now;
                job.finished_at_ms = Some(now);
            }
        }
    }
}

/// Single-flight asynchronous whole-machine update job manager (`system.update.apply`).
///
/// Prevents overlapping package/firmware managers from colliding on locks, keeps HTTP responses
/// immediate (<5ms), and feeds live state into `GET /api/v1/s2?c=get%20system.update` & `s2 watch update`.
#[derive(Default)]
pub struct UpdateJobManager {
    foreground: bool,
    state: Arc<Mutex<Option<UpdateJobSnapshot>>>,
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
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Starts a single-flight background update worker. Returns `Err(Box<active_job>)` if a job
    /// is already running.
    pub fn start_job<F>(
        &self,
        scope: UpdateScope,
        initial_phase: impl Into<String>,
        worker: F,
    ) -> Result<UpdateJobSnapshot, Box<UpdateJobSnapshot>>
    where
        F: FnOnce(UpdateJobHandle) + Send + 'static,
    {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            let active = self.snapshot().unwrap_or(UpdateJobSnapshot {
                job_id: "upd-active".into(),
                scope: scope.as_str().into(),
                state: "applying".into(),
                phase: "Another update job is currently running".into(),
                started_at_ms: now_epoch_ms(),
                updated_at_ms: now_epoch_ms(),
                finished_at_ms: None,
                progress_pct: None,
                reboot_required: false,
                log_tail: Vec::new(),
                error: None,
            });
            return Err(Box::new(active));
        }

        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let now = now_epoch_ms();
        let snap = UpdateJobSnapshot {
            job_id: format!("upd-{now}-{seq}"),
            scope: scope.as_str().into(),
            state: "checking".into(),
            phase: initial_phase.into(),
            started_at_ms: now,
            updated_at_ms: now,
            finished_at_ms: None,
            progress_pct: Some(5),
            reboot_required: false,
            log_tail: Vec::new(),
            error: None,
        };
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = Some(snap.clone());
        }

        let handle = UpdateJobHandle {
            state: Arc::clone(&self.state),
        };
        let running = self.running.clone();
        let fallback = handle.clone();
        let run = move || {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker(handle.clone())));
            if result.is_err() {
                handle.finish_err("Update worker panicked unexpectedly");
            } else if handle
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .is_some_and(|job| job.finished_at_ms.is_none())
            {
                handle.finish_err("Update worker returned without reporting completion");
            }
            running.store(false, Ordering::Release);
        };
        if self.foreground {
            run();
            return Ok(self.snapshot().expect("job was registered"));
        }
        if let Err(error) = std::thread::Builder::new()
            .name(format!("s2-update-{seq}"))
            .spawn(run)
        {
            fallback.finish_err(format!("Cannot start update worker. {error}"));
            let failed = self.snapshot().expect("job was registered");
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
    fn wol_cache_persists_and_resolves_hostnames() {
        let tmp = crate::test_support::unique_path("wol-cache-test.json");

        let cache = WolCache::load_from_path(Some(tmp.clone()));
        cache.record_host_nics(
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
        );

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
