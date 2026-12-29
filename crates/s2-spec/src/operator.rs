//! Agnostic operator lifecycle types & pure-Rust helpers for:
//! - `system.power.*` (`reboot`, `shutdown`, `suspend`, `cancel`, `wake`, `reboot_required`, `wol`)
//! - `system.session.*` (`session.uptime`, `session.lock`)
//! - `system.substrate.*` (`substrate.uptime`, `substrate.restart`)
//!
//! Zero `unsafe`, zero third-party runtime dependencies beyond `serde`.

pub use crate::context::power::{
    PendingPowerAction, PowerDispatch, PowerStatus, WolCacheEntry, WolNicInfo,
};
pub use crate::context::runtime::{SessionEntry, SessionOverview, SubstrateInfo};

/// Default receipt-safe handoff delay (in seconds) for `power.reboot` and `power.shutdown`
/// so HTTP/CLI responses flush cleanly before the OS tears down sockets.
pub const DEFAULT_POWER_DELAY_SECS: u64 = 2;

/// Maximum supported delay (24 hours) for scheduled power operations.
pub const MAX_POWER_DELAY_SECS: u64 = 86_400;

/// Parses a 6-byte Ethernet MAC address in `aa:bb:cc:dd:ee:ff` or `aa-bb-cc-dd-ee-ff` form.
pub fn parse_mac_address(raw: &str) -> Result<[u8; 6], String> {
    let trimmed = raw.trim();
    let sep = if trimmed.contains(':') {
        ':'
    } else if trimmed.contains('-') {
        '-'
    } else {
        return Err(format!(
            "invalid MAC address `{raw}` (expected 6 hex octets like `aa:bb:cc:dd:ee:ff`)"
        ));
    };
    let parts: Vec<&str> = trimmed.split(sep).collect();
    if parts.len() != 6 {
        return Err(format!(
            "invalid MAC address `{raw}` (expected 6 octets, found {})",
            parts.len()
        ));
    }
    let mut out = [0u8; 6];
    for (idx, part) in parts.iter().enumerate() {
        if part.len() != 2 {
            return Err(format!(
                "invalid MAC octet `{part}` in `{raw}` (expected 2 hex digits)"
            ));
        }
        out[idx] = u8::from_str_radix(part, 16)
            .map_err(|_| format!("invalid hex octet `{part}` in MAC `{raw}`"))?;
    }
    if out == [0; 6] || out == [0xFF; 6] {
        return Err(format!(
            "invalid MAC address `{raw}`: all-zero and broadcast MACs cannot be woken"
        ));
    }
    Ok(out)
}

/// Formats a 6-byte MAC address as lowercase colon-separated hex (`aa:bb:cc:dd:ee:ff`).
pub fn format_mac_address(mac: [u8; 6]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

/// Builds a standard 102-byte AMD/IEEE Wake-on-LAN magic packet:
/// 6 synchronization bytes of `0xFF` followed by 16 repetitions of the target 6-byte MAC.
pub fn build_wol_magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut pkt = [0u8; 102];
    pkt[..6].fill(0xFF);
    for i in 0..16 {
        let start = 6 + i * 6;
        pkt[start..start + 6].copy_from_slice(&mac);
    }
    pkt
}

/// Parses an optional delay argument for `power.reboot` / `power.shutdown`.
///
/// Supports empty args (defaults to [`DEFAULT_POWER_DELAY_SECS`] = 2s), bare numbers (`30`),
/// suffixed durations (`2s`, `30s`, `5m`, `1h`), and `delay=<val>` key-value form.
pub fn parse_power_delay_secs(args: &[String]) -> Result<u64, String> {
    if args.is_empty() {
        return Ok(DEFAULT_POWER_DELAY_SECS);
    }
    let mut parsed: Option<u64> = None;
    for raw in args {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }
        let val = if let Some((k, v)) = token.split_once('=') {
            if !k.eq_ignore_ascii_case("delay") {
                return Err(format!(
                    "unsupported parameter `{token}` (supported: `delay=<secs|Xs|Xm|Xh>`)"
                ));
            }
            v.trim()
        } else if token.eq_ignore_ascii_case("now") {
            "0"
        } else {
            token
        };
        let secs = parse_compact_seconds(val)?;
        if secs > MAX_POWER_DELAY_SECS {
            return Err(format!(
                "power delay `{val}` exceeds maximum allowed {}s (24h)",
                MAX_POWER_DELAY_SECS
            ));
        }
        if parsed.replace(secs).is_some() {
            return Err("Specify a single power delay".into());
        }
    }
    Ok(parsed.unwrap_or(DEFAULT_POWER_DELAY_SECS))
}

fn parse_compact_seconds(raw: &str) -> Result<u64, String> {
    let low = raw.trim().to_ascii_lowercase();
    if low.is_empty() {
        return Err("empty delay value".into());
    }
    if low == "now" {
        return Ok(0);
    }
    let (num_str, mult) = if let Some(s) = low.strip_suffix('s') {
        (s, 1u64)
    } else if let Some(s) = low.strip_suffix('m') {
        (s, 60u64)
    } else if let Some(s) = low.strip_suffix('h') {
        (s, 3600u64)
    } else {
        (low.as_str(), 1u64)
    };
    let n: u64 = num_str.parse().map_err(|_| {
        format!("invalid delay `{raw}` (expected seconds or duration like `2s`, `30s`, `5m`)")
    })?;
    n.checked_mul(mult)
        .ok_or_else(|| format!("delay `{raw}` overflowed"))
}

/// Formats an uptime duration into a compact operator-friendly string (e.g. `2d 4h 12m`, `38m 10s`).
pub fn format_uptime_compact(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem = secs % 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m {rem}s")
    } else {
        format!("{rem}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_parsing_and_wol_magic_packet_are_spec_compliant() {
        let mac = parse_mac_address("AA:BB:CC:11:22:33").unwrap();
        assert_eq!(mac, [0xAA, 0xBB, 0xCC, 0x11, 0x22, 0x33]);
        assert_eq!(format_mac_address(mac), "aa:bb:cc:11:22:33");
        assert_eq!(parse_mac_address("aa-bb-cc-11-22-33").unwrap(), mac);

        let pkt = build_wol_magic_packet(mac);
        assert_eq!(pkt.len(), 102);
        assert_eq!(&pkt[..6], &[0xFF; 6]);
        for i in 0..16 {
            assert_eq!(&pkt[6 + i * 6..6 + (i + 1) * 6], &mac);
        }

        assert!(parse_mac_address("00:00:00:00:00:00").is_err());
        assert!(parse_mac_address("ff:ff:ff:ff:ff:ff").is_err());
        assert!(parse_mac_address("not-a-mac").is_err());
    }

    #[test]
    fn power_delay_parsing_supports_default_units_and_bounds() {
        assert_eq!(
            parse_power_delay_secs(&[]).unwrap(),
            DEFAULT_POWER_DELAY_SECS
        );
        assert_eq!(parse_power_delay_secs(&["delay=15s".into()]).unwrap(), 15);
        assert_eq!(parse_power_delay_secs(&["delay=5m".into()]).unwrap(), 300);
        assert_eq!(parse_power_delay_secs(&["1h".into()]).unwrap(), 3600);
        assert_eq!(parse_power_delay_secs(&["delay=0".into()]).unwrap(), 0);
        assert_eq!(parse_power_delay_secs(&["now".into()]).unwrap(), 0);
        assert!(parse_power_delay_secs(&["delay=999999s".into()]).is_err());
        assert!(parse_power_delay_secs(&["bogus=5".into()]).is_err());
    }
}
