use crate::{KoiBridge, S2_MDNS_SERVICE_TYPE};
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use s2_engine::S2Error;
use s2_spec::MachineCard;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::Duration;

const SHUTDOWN_WAIT: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Link {
    name: String,
    ip: IpAddr,
    index: Option<u32>,
    p2p: bool,
}

pub(crate) fn usable(ip: IpAddr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && match ip {
            IpAddr::V4(ip) => !ip.is_link_local() && !ip.is_broadcast() && ip.octets()[0] != 0,
            IpAddr::V6(ip) => !ip.is_unicast_link_local() && ip.to_ipv4_mapped().is_none(),
        }
}

fn internal(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "docker",
        "virbr",
        "cni",
        "podman",
        "vethernet (wsl",
        "vethernet (default switch)",
        "vethernet (docker",
    ]
    .iter()
    .any(|prefix| n.starts_with(prefix))
        || n == "wsl"
        || (n.starts_with("veth") && !n.starts_with("vethernet"))
        || n.strip_prefix("br-")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_hexdigit()))
}

#[derive(Debug, PartialEq, Eq)]
enum Preference {
    Standalone,
    Wait,
    Koi(Ipv4Addr),
}

fn preference(info: &serde_json::Value) -> Preference {
    if info.get("active").and_then(|v| v.as_bool()) != Some(true) {
        return Preference::Standalone;
    }
    match info.get("lan_ip") {
        None => Preference::Standalone,
        Some(v) => v
            .as_str()
            .and_then(|s| s.parse().ok())
            .map(Preference::Koi)
            .unwrap_or(Preference::Wait),
    }
}

fn select(
    links: impl Iterator<Item = (Link, bool)>,
    bind: IpAddr,
    koi: Preference,
    route: Option<IpAddr>,
) -> Option<Link> {
    let explicit = !bind.is_unspecified();
    links
        .filter(|(link, up)| {
            if !up || !usable(link.ip) || link.ip.is_ipv4() != bind.is_ipv4() {
                return false;
            }
            if explicit {
                return link.ip == bind;
            }
            if link.p2p || internal(&link.name) {
                return false;
            }
            match koi {
                Preference::Standalone => true,
                Preference::Wait => false,
                Preference::Koi(ip) => link.ip == ip,
            }
        })
        .map(|(link, _)| link)
        .min_by(|a, b| (Some(a.ip) != route, a).cmp(&(Some(b.ip) != route, b)))
}

fn choose(bind: IpAddr, koi: Option<&KoiBridge>) -> Option<Link> {
    let standalone = bind.is_unspecified() && bind.is_ipv4();
    let pref = if standalone {
        koi.and_then(KoiBridge::lan_snapshot)
            .as_ref()
            .map(preference)
            .unwrap_or(Preference::Standalone)
    } else {
        Preference::Standalone
    };
    let route = if standalone && pref == Preference::Standalone {
        UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
            .ok()
            .and_then(|s| {
                s.connect("192.0.2.1:80").ok()?;
                Some(s.local_addr().ok()?.ip())
            })
    } else {
        None
    };
    let links = if_addrs::get_if_addrs().ok()?.into_iter().map(|i| {
        let up = i.is_oper_up();
        (
            Link {
                p2p: i.is_p2p(),
                ip: i.ip(),
                name: i.name,
                index: i.index,
            },
            up,
        )
    });
    select(links, bind, pref, route)
}

/// Use the same IPv4 selection for browse and publish. A daemon with
/// no eligible link must never enqueue even a PTR question.
pub(crate) fn browse_daemon(koi: &KoiBridge) -> Option<ServiceDaemon> {
    let link = choose(Ipv4Addr::UNSPECIFIED.into(), Some(koi))?;
    let daemon = ServiceDaemon::new().ok()?;
    if daemon.disable_interface(IfKind::All).is_err()
        || daemon.enable_interface(IfKind::Addr(link.ip)).is_err()
    {
        let _ = daemon.shutdown();
        return None;
    }
    Some(daemon)
}

struct Publication {
    daemon: ServiceDaemon,
    link: Link,
    fullname: String,
}

impl Drop for Publication {
    fn drop(&mut self) {
        if let Ok(rx) = self.daemon.unregister(&self.fullname) {
            let _ = rx.recv_timeout(SHUTDOWN_WAIT);
        }
        if let Ok(rx) = self.daemon.shutdown() {
            let _ = rx.recv_timeout(SHUTDOWN_WAIT);
        }
    }
}

/// IPv4 listeners publish one eligible A record. A machine without an
/// eligible link stays idle until the next reconciliation.
pub struct MdnsAdvertiser {
    publication: Option<Publication>,
    addr: SocketAddr,
    fullname: String,
    card: MachineCard,
    koi: Option<KoiBridge>,
}

impl MdnsAdvertiser {
    pub fn start(card: &MachineCard, port: u16) -> Result<Self, S2Error> {
        Self::start_on(card, SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)), None)
    }

    pub fn start_on(
        card: &MachineCard,
        addr: SocketAddr,
        koi: Option<KoiBridge>,
    ) -> Result<Self, S2Error> {
        let mut adv = Self {
            publication: None,
            addr,
            fullname: format!("{}.{S2_MDNS_SERVICE_TYPE}", sanitize_instance(&card.id)),
            card: card.clone(),
            koi,
        };
        adv.reconcile(None)?;
        Ok(adv)
    }

    pub fn update(&mut self, card: &MachineCard) -> Result<(), S2Error> {
        self.reconcile(Some(card))
    }

    pub fn reconcile(&mut self, card: Option<&MachineCard>) -> Result<(), S2Error> {
        let link = choose(self.addr.ip(), self.koi.as_ref());
        let changed = card
            .is_some_and(|c| c.id != self.card.id || c.to_mdns_txt() != self.card.to_mdns_txt());
        if let Some(card) = card {
            self.card = card.clone();
        }
        if link.as_ref() == self.publication.as_ref().map(|p| &p.link) && !changed {
            return Ok(());
        }
        let Some(link) = link else {
            self.publication = None;
            return Ok(());
        };
        let fullname = format!(
            "{}.{S2_MDNS_SERVICE_TYPE}",
            sanitize_instance(&self.card.id)
        );
        if self
            .publication
            .as_ref()
            .is_some_and(|p| p.link != link || p.fullname != fullname)
        {
            self.publication = None;
        }
        let info = build_service_info(&self.card, self.addr.port(), link.ip)?;
        self.fullname = info.get_fullname().to_owned();
        let err = |e| S2Error::Adapter(format!("mDNS registration failed: {e}"));
        let publication = if let Some(p) = self.publication.take() {
            p
        } else {
            let p = Publication {
                daemon: ServiceDaemon::new().map_err(err)?,
                link,
                fullname: self.fullname.clone(),
            };
            p.daemon.disable_interface(IfKind::All).map_err(err)?;
            p.daemon
                .enable_interface(IfKind::Addr(p.link.ip))
                .map_err(err)?;
            p
        };
        publication.daemon.register(info).map_err(err)?;
        self.publication = Some(publication);
        Ok(())
    }

    pub fn address(&self) -> Option<IpAddr> {
        self.publication.as_ref().map(|p| p.link.ip)
    }
    pub fn fullname(&self) -> &str {
        &self.fullname
    }
    pub const fn port(&self) -> u16 {
        self.addr.port()
    }
    pub fn shutdown(self) {
        drop(self)
    }
}

fn build_service_info(card: &MachineCard, port: u16, ip: IpAddr) -> Result<ServiceInfo, S2Error> {
    let mut properties: HashMap<String, String> = card.to_mdns_txt().into_iter().collect();
    if ip.is_ipv4() {
        properties.insert("ip4".into(), ip.to_string());
    }
    ServiceInfo::new(
        S2_MDNS_SERVICE_TYPE,
        &sanitize_instance(&card.id),
        &format!("{}.local.", sanitize_host(&card.id)),
        ip,
        port,
        properties,
    )
    .map_err(|e| S2Error::Adapter(format!("failed to build mDNS ServiceInfo: {e}")))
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

    fn link(name: &str, ip: &str) -> (Link, bool) {
        (
            Link {
                name: name.into(),
                ip: ip.parse().unwrap(),
                index: Some(1),
                p2p: false,
            },
            true,
        )
    }

    #[test]
    fn interfaces_do_not_depend_on_enumeration_or_private_range() {
        let wildcard = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
        let lan = link("eth0", "192.168.50.5");
        let docker = link("docker0", "172.17.0.1");
        for links in [[lan.clone(), docker.clone()], [docker.clone(), lan.clone()]] {
            assert_eq!(
                select(
                    links.into_iter(),
                    wildcard,
                    Preference::Standalone,
                    Some(docker.0.ip)
                ),
                Some(lan.0.clone())
            );
        }
        assert_eq!(
            select(
                [docker.clone()].into_iter(),
                wildcard,
                Preference::Standalone,
                None
            ),
            None
        );
        assert_eq!(
            select(
                [docker.clone()].into_iter(),
                docker.0.ip,
                Preference::Standalone,
                None
            ),
            Some(docker.0)
        );
        let isolated = link("en0", "172.22.5.7");
        let isolated_links = [isolated.clone(), lan.clone()];
        assert_eq!(
            select(
                isolated_links.clone().into_iter(),
                wildcard,
                Preference::Standalone,
                None
            ),
            Some(isolated.0.clone())
        );
        assert_eq!(
            select(
                isolated_links.clone().into_iter(),
                wildcard,
                Preference::Standalone,
                Some(lan.0.ip)
            ),
            Some(lan.0.clone())
        );
        assert_eq!(
            select(
                isolated_links.into_iter(),
                wildcard,
                Preference::Koi("172.22.5.7".parse().unwrap()),
                Some(lan.0.ip)
            ),
            Some(isolated.0.clone())
        );
        assert_eq!(
            select(
                [lan.clone()].into_iter(),
                isolated.0.ip,
                Preference::Standalone,
                None
            ),
            None
        );
        assert_eq!(
            select([lan.clone()].into_iter(), wildcard, Preference::Wait, None),
            None
        );
        assert_eq!(
            select(
                [lan].into_iter(),
                wildcard,
                Preference::Koi("172.22.5.7".parse().unwrap()),
                None
            ),
            None
        );
    }

    #[test]
    fn reject_unusable_links_and_distinguish_null_from_legacy() {
        let mut down = link("en1", "192.168.0.2");
        down.1 = false;
        let mut vpn = link("tun0", "10.8.0.1");
        vpn.0.p2p = true;
        assert_eq!(
            select(
                [vpn.clone()].into_iter(),
                vpn.0.ip,
                Preference::Standalone,
                None
            ),
            Some(vpn.0.clone())
        );
        let ips = [
            down,
            vpn,
            link("WSL", "172.23.0.1"),
            link("vEthernet (WSL)", "172.22.1.1"),
            link("vethabc", "192.168.1.1"),
            link("br-abc012", "192.168.0.1"),
            link("eth3", "0.0.0.0"),
            link("wlan0", "169.254.1.2"),
            link("lo", "127.0.0.1"),
            link("eth4", "224.0.0.251"),
        ];
        let wildcard = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
        assert_eq!(
            select(
                ips.clone().into_iter(),
                wildcard,
                Preference::Standalone,
                None
            ),
            None
        );
        let eth = link("vEthernet (External)", "10.1.0.2");
        assert_eq!(
            select(
                ips.into_iter().chain([eth.clone()]),
                wildcard,
                Preference::Standalone,
                None
            ),
            Some(eth.0)
        );
        assert_eq!(
            preference(&serde_json::json!({"active":true,"lan_ip":null})),
            Preference::Wait
        );
        assert_eq!(
            preference(&serde_json::json!({"active":true})),
            Preference::Standalone
        );
        assert_eq!(
            preference(&serde_json::json!({"active":false,"lan_ip":null})),
            Preference::Standalone
        );
    }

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
