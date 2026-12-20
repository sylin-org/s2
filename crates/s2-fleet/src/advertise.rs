use crate::S2_MDNS_SERVICE_TYPE;
use mdns_sd::{ServiceDaemon, ServiceInfo};
use s2_engine::S2Error;
use s2_spec::MachineCard;
use std::collections::HashMap;
use std::time::Duration;

const SHUTDOWN_WAIT: Duration = Duration::from_millis(250);

/// Advertises a local host's [`MachineCard`] on the LAN via mDNS (`_s2._tcp.local.`).
///
/// Uses `mdns-sd` with `.enable_addr_auto()` so active non-loopback LAN interfaces
/// are announced automatically. Dropping or calling [`MdnsAdvertiser::shutdown`]
/// cleanly unregisters the service so leaving peers disappear promptly.
pub struct MdnsAdvertiser {
    daemon: ServiceDaemon,
    fullname: String,
    service_port: u16,
    active: bool,
}

impl MdnsAdvertiser {
    /// Starts advertising `card` on `port` over `_s2._tcp.local.`.
    pub fn start(card: &MachineCard, port: u16) -> Result<Self, S2Error> {
        let daemon = ServiceDaemon::new()
            .map_err(|e| S2Error::Adapter(format!("failed to start mDNS advertiser daemon: {e}")))?;
        let info = build_service_info(card, port)?;
        let fullname = info.get_fullname().to_owned();

        daemon.register(info).map_err(|e| {
            shutdown_daemon_quietly(&daemon);
            S2Error::Adapter(format!("failed to register mDNS service `{fullname}`: {e}"))
        })?;

        Ok(Self {
            daemon,
            fullname,
            service_port: port,
            active: true,
        })
    }

    /// Re-registers updated TXT properties for the advertised host (e.g., on `health` or `anomalies` change).
    pub fn update(&mut self, card: &MachineCard) -> Result<(), S2Error> {
        if !self.active {
            return Err(S2Error::Adapter(
                "cannot update mDNS advertiser after shutdown".to_owned(),
            ));
        }

        let info = build_service_info(card, self.service_port)?;
        let new_fullname = info.get_fullname().to_owned();

        if new_fullname != self.fullname
            && let Ok(rx) = self.daemon.unregister(&self.fullname)
        {
            let _ = rx.recv_timeout(SHUTDOWN_WAIT);
        }

        self.daemon.register(info).map_err(|e| {
            S2Error::Adapter(format!(
                "failed to update mDNS service `{new_fullname}`: {e}"
            ))
        })?;
        self.fullname = new_fullname;
        Ok(())
    }

    /// Returns the fully qualified DNS-SD instance name (e.g. `node-zero._s2._tcp.local.`).
    pub fn fullname(&self) -> &str {
        &self.fullname
    }

    /// Returns the advertised TCP port.
    pub const fn port(&self) -> u16 {
        self.service_port
    }

    /// Cleanly unregisters the service and shuts down the underlying mDNS daemon.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;

        if let Ok(rx) = self.daemon.unregister(&self.fullname) {
            let _ = rx.recv_timeout(SHUTDOWN_WAIT);
        }
        shutdown_daemon_quietly(&self.daemon);
    }
}

impl Drop for MdnsAdvertiser {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

fn shutdown_daemon_quietly(daemon: &ServiceDaemon) {
    if let Ok(rx) = daemon.shutdown() {
        let _ = rx.recv_timeout(SHUTDOWN_WAIT);
    }
}

fn build_service_info(card: &MachineCard, port: u16) -> Result<ServiceInfo, S2Error> {
    let instance = sanitize_instance(&card.id);
    let host_label = sanitize_host(&card.id);
    let host_name = format!("{host_label}.local.");
    let properties: HashMap<String, String> = card.to_mdns_txt().into_iter().collect();

    let info = ServiceInfo::new(
        S2_MDNS_SERVICE_TYPE,
        &instance,
        &host_name,
        "",
        port,
        properties,
    )
    .map_err(|e| S2Error::Adapter(format!("failed to build mDNS ServiceInfo: {e}")))?
    .enable_addr_auto();

    Ok(info)
}

/// Sanitizes an arbitrary host ID into a valid RFC 1035 / mDNS single host label (`<= 63` bytes).
pub(crate) fn sanitize_host(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(63));
    let mut last_dash = false;

    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 63 {
            break;
        }
    }

    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "s2-host".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Sanitizes an arbitrary host ID into a valid DNS-SD instance label without embedded dots or control chars.
pub(crate) fn sanitize_instance(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(63));

    for ch in raw.trim().chars() {
        if ch == '.' || ch.is_ascii_control() {
            out.push('-');
        } else {
            out.push(ch);
        }
        if out.len() >= 63 {
            break;
        }
    }

    let trimmed = out.trim().trim_matches('-');
    if trimmed.is_empty() {
        "s2-host".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_host_normalizes_to_rfc_label() {
        assert_eq!(sanitize_host("Node-Zero"), "node-zero");
        assert_eq!(sanitize_host("my host.corp.local"), "my-host-corp-local");
        assert_eq!(sanitize_host("   ---   "), "s2-host");
        assert!(sanitize_host(&"a".repeat(100)).len() <= 63);
    }

    #[test]
    fn sanitize_instance_preserves_case_and_replaces_dots() {
        assert_eq!(sanitize_instance("Workstation-01"), "Workstation-01");
        assert_eq!(sanitize_instance("box.lan"), "box-lan");
        assert_eq!(sanitize_instance(""), "s2-host");
    }
}
