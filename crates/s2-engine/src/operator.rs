//! Shared pure-Rust operator runtime helpers:
//! - [`WolCache`]: persistent local Wake-on-LAN registry (`~/.s2/wol-cache.json`) and UDP magic-packet sender.
//! - [`PowerActionScheduler`]: receipt-safe cancellable delay timer for `power.reboot`, `power.shutdown`, and `power.suspend`.
//!
//! Strictly `#![forbid(unsafe_code)]`, zero third-party dependencies beyond stdlib/serde.

use s2_spec::{
    PendingPowerAction, WolCacheEntry, WolNicInfo, build_wol_magic_packet, format_mac_address,
    parse_mac_address,
};
use std::collections::BTreeMap;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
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
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)?;
    Some(home.join(".s2").join("wol-cache.json"))
}

/// Thread-safe Wake-on-LAN cache persisted to `~/.s2/wol-cache.json` so offline fleet hosts
/// remain wakeable by hostname even after disappearing from mDNS.
pub struct WolCache {
    path: Option<PathBuf>,
    entries: Mutex<BTreeMap<String, WolCacheEntry>>,
}

impl WolCache {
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
    pub fn record_host_nics(
        &self,
        hostname: &str,
        os_family: Option<&str>,
        nics: &[WolNicInfo],
    ) {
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
/// Guarantees that the HTTP/CLI `200 OK` receipt is flushed cleanly before the OS begins
/// shutting down sockets, and allows `system.power.cancel` to abort any pending countdown.
#[derive(Default)]
pub struct PowerActionScheduler {
    active: Arc<Mutex<Option<ActiveSchedule>>>,
}

impl PowerActionScheduler {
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
    ) -> PendingPowerAction
    where
        F: FnOnce() + Send + 'static,
    {
        let now = now_epoch_ms();
        let info = PendingPowerAction {
            action: action.into(),
            scheduled_at_ms: now,
            executes_at_ms: now.saturating_add(delay_secs.saturating_mul(1000)),
            delay_secs,
            native_action: native_action.into(),
        };
        let cancel_flag = Arc::new(AtomicBool::new(false));
        {
            let mut guard = self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(prev) = guard.take() {
                prev.cancelled.store(true, Ordering::Release);
            }
            *guard = Some(ActiveSchedule {
                info: info.clone(),
                cancelled: Arc::clone(&cancel_flag),
            });
        }

        let active_ref = Arc::clone(&self.active);
        let cancel_ref = Arc::clone(&cancel_flag);
        let _ = std::thread::Builder::new()
            .name(format!("s2-power-{}", info.action))
            .spawn(move || {
                // Sleep in 200ms slices so cancellation takes effect almost immediately.
                let mut remaining_ms = delay_secs.saturating_mul(1000);
                while remaining_ms > 0 {
                    if cancel_ref.load(Ordering::Acquire) {
                        return;
                    }
                    let slice = remaining_ms.min(200);
                    std::thread::sleep(Duration::from_millis(slice));
                    remaining_ms = remaining_ms.saturating_sub(slice);
                }
                if cancel_ref.load(Ordering::Acquire) {
                    return;
                }
                // Clear active slot only if it still corresponds to this schedule.
                {
                    let mut guard = active_ref
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if guard
                        .as_ref()
                        .is_some_and(|cur| Arc::ptr_eq(&cur.cancelled, &cancel_ref))
                    {
                        *guard = None;
                    }
                }
                if !cancel_ref.load(Ordering::Acquire) {
                    execute();
                }
            });

        info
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wol_cache_persists_and_resolves_hostnames() {
        let tmp = std::env::temp_dir().join(format!("s2-wol-cache-test-{}.json", std::process::id()));
        let _ = fs::remove_file(&tmp);

        let cache = WolCache::load_from_path(Some(tmp.clone()));
        cache.record_host_nics(
            "test-popos",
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
            .lookup_hostname("TEST-POPOS.local")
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

        let scheduled = scheduler.schedule("reboot", 5, "systemctl reboot", move || {
            fired_ref.store(true, Ordering::Release);
        });
        assert_eq!(scheduled.action, "reboot");
        assert!(scheduler.pending().is_some());

        let cancelled = scheduler.cancel().expect("should cancel active action");
        assert_eq!(cancelled.action, "reboot");
        assert!(scheduler.pending().is_none());

        std::thread::sleep(Duration::from_millis(250));
        assert!(!fired.load(Ordering::Acquire));
    }
}
