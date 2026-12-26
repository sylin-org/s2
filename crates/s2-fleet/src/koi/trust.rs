use super::*;
/// Transport assurance level for reaching a peer or executing a remote operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportAssurance {
    Local,
    KoiVerified,
    AmbientHttp,
    Unavailable,
}

impl TransportAssurance {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::KoiVerified => "koi_verified",
            Self::AmbientHttp => "ambient_http",
            Self::Unavailable => "unavailable",
        }
    }
}

impl fmt::Display for TransportAssurance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Decoupled discovery, identity, transport assurance, endpoint readiness, and host health signals for a peer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerSignals {
    pub discovered_address: String,
    pub verified_identity: Option<String>,
    pub https_url: Option<String>,
    pub endpoint_ready: Option<bool>,
    pub host_health: CardHealth,
    pub coverage: CoverageState,
    pub trust_expired: bool,
    pub assurance: TransportAssurance,
}

impl PeerSignals {
    /// Derives decoupled peer signals from a discovered [`MachineCard`] and optional live [`KoiSpaceContext`].
    pub fn from_card_and_koi(card: &MachineCard, koi_ctx: Option<&KoiSpaceContext>) -> Self {
        let addr = card.address.trim();
        let discovered_address = if !addr.is_empty() && card.port > 0 {
            format!("{addr}:{}", card.port)
        } else {
            addr.to_owned()
        };

        let key = card.id.trim().to_ascii_lowercase();
        let trust_expired = koi_ctx.is_some_and(|ctx| {
            ctx.expired_or_revoked_set.contains(&key)
                || (ctx.roster_stale && card.trust == CardTrust::Verified)
        });

        let verified_identity = if trust_expired {
            None
        } else if let Some(ctx) = koi_ctx {
            ctx.verified_identities.get(&key).cloned()
        } else if card.trust == CardTrust::Verified && !card.id.trim().is_empty() {
            Some(card.id.trim().to_owned())
        } else {
            None
        };

        let https_url = if trust_expired {
            None
        } else if let Some(ctx) = koi_ctx {
            if ctx.verified_set.contains(&key) {
                ctx.mesh_s2_urls.get(&key).cloned()
            } else {
                None
            }
        } else {
            let trimmed = card.https_url.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        };

        let endpoint_ready = koi_ctx.and_then(|ctx| ctx.endpoint_readiness.get(&key).copied());

        let has_https = https_url.as_deref().is_some_and(|u| {
            u.len() > 8
                && u.get(..8)
                    .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        });

        let assurance = if card.trust == CardTrust::Local {
            TransportAssurance::Local
        } else if trust_expired {
            TransportAssurance::Unavailable
        } else if verified_identity.is_some() && has_https {
            TransportAssurance::KoiVerified
        } else if card.trust == CardTrust::Verified {
            // Verified peer without a valid verified HTTPS route must never silently downgrade.
            TransportAssurance::Unavailable
        } else if !addr.is_empty() && card.port > 0 {
            TransportAssurance::AmbientHttp
        } else {
            TransportAssurance::Unavailable
        };

        Self {
            discovered_address,
            verified_identity,
            https_url,
            endpoint_ready,
            host_health: card.health,
            coverage: card.coverage,
            trust_expired,
            assurance,
        }
    }
}

pub(super) fn is_machine_trust_invalid(row: &MachineRow) -> bool {
    !matches!(row.state.as_str(), "member" | "listed")
        || matches!(
            row.web_root_status.to_ascii_lowercase().as_str(),
            "revoked" | "expired"
        )
}

pub(super) fn is_route_expired(route: &KoiMeshRouteRow, now_unix_secs: u64) -> bool {
    if route.expired {
        return true;
    }
    let state = route.state.trim().to_ascii_lowercase();
    if matches!(state.as_str(), "revoked" | "removed" | "expired" | "stale") {
        return true;
    }
    if let Some(ref exp_val) = route.expires_at
        && let Some(exp_secs) = parse_expiry_unix_secs(exp_val)
        && exp_secs <= now_unix_secs
    {
        return true;
    }
    false
}

pub(super) fn extract_generation_host(generation: &str) -> Option<String> {
    let trimmed = generation.trim();
    if trimmed.is_empty() {
        return None;
    }
    let host = match trimmed.rsplit_once(':') {
        Some((h, port)) if !h.trim().is_empty() && port.trim().parse::<u16>().is_ok() => h.trim(),
        _ => trimmed,
    };
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

pub(super) fn parse_expiry_unix_secs(val: &Value) -> Option<u64> {
    if let Some(n) = val.as_u64() {
        return Some(normalize_epoch_secs(n));
    }
    if let Some(n) = val.as_i64() {
        return if n <= 0 {
            Some(0)
        } else {
            Some(normalize_epoch_secs(n as u64))
        };
    }
    let s = val.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<u64>() {
        return Some(normalize_epoch_secs(n));
    }
    parse_rfc3339_utc_secs(s)
}

fn normalize_epoch_secs(raw: u64) -> u64 {
    if raw >= 1_000_000_000_000 {
        raw / 1_000
    } else {
        raw
    }
}

fn parse_rfc3339_utc_secs(input: &str) -> Option<u64> {
    let (date_part, time_tz) = input.split_once('T').or_else(|| input.split_once('t'))?;
    let mut date_iter = date_part.split('-');
    let year: i64 = date_iter.next()?.parse().ok()?;
    let month: u32 = date_iter.next()?.parse().ok()?;
    let day: u32 = date_iter.next()?.parse().ok()?;
    if date_iter.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let (time_part, offset_secs): (&str, i64) = if let Some(stripped) = time_tz
        .strip_suffix('Z')
        .or_else(|| time_tz.strip_suffix('z'))
    {
        (stripped, 0)
    } else if let Some(pos) = time_tz.rfind(['+', '-']) {
        let sign = if time_tz.as_bytes()[pos] == b'-' {
            -1
        } else {
            1
        };
        let (hh, mm) = time_tz[pos + 1..].split_once(':')?;
        let oh: i64 = hh.parse().ok()?;
        let om: i64 = mm.parse().ok()?;
        (&time_tz[..pos], sign * (oh * 3600 + om * 60))
    } else {
        (time_tz, 0)
    };

    let core_time = time_part.split('.').next()?;
    let mut time_iter = core_time.split(':');
    let hour: i64 = time_iter.next()?.parse().ok()?;
    let min: i64 = time_iter.next()?.parse().ok()?;
    let sec: i64 = time_iter.next()?.parse().ok()?;
    if time_iter.next().is_some()
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }

    let days = days_from_civil(year, month, day);
    let total = days * 86_400 + hour * 3600 + min * 60 + sec - offset_secs;
    if total < 0 {
        Some(0)
    } else {
        Some(total as u64)
    }
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
