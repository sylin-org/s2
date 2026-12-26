use crate::audio::parse_sndstat;
use std::fs;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PROBE_CACHE_TTL: Duration = Duration::from_secs(2);

/// Detected FreeBSD audio backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioBackend {
    None,
    OssMixer,
}

impl AudioBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::OssMixer => "freebsd/oss-mixer",
        }
    }
}

/// Snapshot of genuinely available Tier-0 namespaces on this FreeBSD host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FreeBsdNamespaceProbe {
    pub audio: AudioBackend,
}

impl FreeBsdNamespaceProbe {
    pub fn with_oss_audio() -> Self {
        Self {
            audio: AudioBackend::OssMixer,
        }
    }

    pub fn headless_no_audio() -> Self {
        Self {
            audio: AudioBackend::None,
        }
    }
}

/// Cached or pinned namespace probe stored on `FreeBsdAdapter`.
#[derive(Clone, Debug)]
pub struct CachedProbe {
    pub probe: FreeBsdNamespaceProbe,
    pub pinned: bool,
    pub captured_at: Instant,
}

pub fn probe_host_namespaces() -> FreeBsdNamespaceProbe {
    let has_oss = fs::read_to_string("/dev/sndstat")
        .ok()
        .map(|s| !parse_sndstat(&s).is_empty())
        .unwrap_or(false);
    FreeBsdNamespaceProbe {
        audio: if has_oss {
            AudioBackend::OssMixer
        } else {
            AudioBackend::None
        },
    }
}

pub fn resolve_probe(cache: &Mutex<Option<CachedProbe>>) -> FreeBsdNamespaceProbe {
    if let Ok(guard) = cache.lock()
        && let Some(ref entry) = *guard
        && (entry.pinned || entry.captured_at.elapsed() < PROBE_CACHE_TTL)
    {
        return entry.probe.clone();
    }

    let fresh = probe_host_namespaces();
    if let Ok(mut guard) = cache.lock() {
        if let Some(ref entry) = *guard
            && entry.pinned
        {
            return entry.probe.clone();
        }
        *guard = Some(CachedProbe {
            probe: fresh.clone(),
            pinned: false,
            captured_at: Instant::now(),
        });
    }
    fresh
}
