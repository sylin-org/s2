use crate::advertise;
use crate::card::service_info_to_card;
use crate::{KoiBridge, MdnsFleetProvider, S2_MDNS_SERVICE_TYPE, http_client};
use mdns_sd::ServiceEvent;
use s2_engine::S2Response;
use s2_spec::MachineCard;
use std::collections::{BTreeMap, HashSet};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

const STATIC_CARD_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const STATIC_CARD_READ_TIMEOUT: Duration = Duration::from_secs(2);
const DAEMON_SHUTDOWN_WAIT: Duration = Duration::from_millis(200);

impl MdnsFleetProvider {
    pub(crate) fn ordinary_cards(&self) -> BTreeMap<String, MachineCard> {
        let mut cards: BTreeMap<String, MachineCard> = BTreeMap::new();
        let mut seen_endpoints: HashSet<(String, u16)> = HashSet::new();

        // Gear-1: bounded interface-selected mDNS browse over `_s2._tcp.local.`.
        if !self.browse_timeout().is_zero() {
            browse_mdns_cards(
                &self.koi,
                self.browse_timeout(),
                &mut cards,
                &mut seen_endpoints,
            );
        }

        // Fallback: query any explicitly configured static peers not yet discovered via mDNS.
        for raw_url in self.static_peers() {
            let Ok(parsed) = http_client::parse_peer_url(raw_url) else {
                continue;
            };
            let endpoint_key = (parsed.host.to_ascii_lowercase(), parsed.port);
            if seen_endpoints.contains(&endpoint_key) {
                continue;
            }

            let card_path = format!("{}/api/v1/s2?c=card", parsed.base_path);
            let Ok(resp) = http_client::http_get_json::<S2Response>(
                &parsed.host,
                parsed.port,
                &card_path,
                STATIC_CARD_CONNECT_TIMEOUT,
                STATIC_CARD_READ_TIMEOUT,
            ) else {
                continue;
            };

            if let S2Response::Card(mut card) = resp {
                card.address = parsed.host;
                card.port = u64::from(parsed.port);
                let key = card.id.to_ascii_lowercase();
                seen_endpoints.insert(endpoint_key);
                cards.entry(key).or_insert(card);
            }
        }

        cards
    }
}

fn browse_mdns_cards(
    koi: &KoiBridge,
    browse_timeout: Duration,
    cards: &mut BTreeMap<String, MachineCard>,
    seen_endpoints: &mut HashSet<(String, u16)>,
) {
    let Some(daemon) = advertise::browse_daemon(koi) else {
        // Gracefully tolerate mDNS bind failures in restricted sandboxes.
        return;
    };

    let Ok(receiver) = daemon.browse(S2_MDNS_SERVICE_TYPE) else {
        if let Ok(rx) = daemon.shutdown() {
            let _ = rx.recv_timeout(DAEMON_SHUTDOWN_WAIT);
        }
        return;
    };

    let deadline = Instant::now() + browse_timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline.saturating_duration_since(now);
        match receiver.recv_timeout(remaining) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                if let Some(card) = service_info_to_card(&info) {
                    let key = card.id.to_ascii_lowercase();
                    if let Ok(port_u16) = u16::try_from(card.port) {
                        seen_endpoints.insert((card.address.to_ascii_lowercase(), port_u16));
                    }
                    // Never allow a later IPv6-only resolution to overwrite a reachable IPv4 address.
                    let preserve_existing_v4 = cards.get(&key).is_some_and(|existing| {
                        existing.address.parse::<Ipv4Addr>().is_ok()
                            && card.address.parse::<Ipv4Addr>().is_err()
                    });
                    if !preserve_existing_v4 {
                        cards.insert(key, card);
                    }
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }

    let _ = daemon.stop_browse(S2_MDNS_SERVICE_TYPE);
    if let Ok(rx) = daemon.shutdown() {
        let _ = rx.recv_timeout(DAEMON_SHUTDOWN_WAIT);
    }
}
