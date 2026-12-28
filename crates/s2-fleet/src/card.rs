use crate::S2_MDNS_SERVICE_TYPE;
use crate::advertise;
use mdns_sd::ServiceInfo;
use s2_spec::MachineCard;
use std::net::{IpAddr, Ipv4Addr};

pub(crate) fn service_info_to_card(info: &ServiceInfo) -> Option<MachineCard> {
    let instance_id = extract_instance_id(info.get_fullname(), info.get_type());
    let mut addr_str = select_preferred_address(info)?;
    let txt_pairs: Vec<(String, String)> = info
        .get_properties()
        .iter()
        .map(|prop| (prop.key().to_owned(), prop.val_str().to_owned()))
        .collect();

    // If mDNS resolved only an IPv6 address (e.g., FreeBSD `udp6 *:5353` fallback when another
    // daemon owns `udp4 *:5353`), prefer a valid non-loopback `ip4` TXT hint when advertised.
    if addr_str.parse::<Ipv4Addr>().is_err()
        && let Some((_, ip4_raw)) = txt_pairs.iter().find(|(k, _)| k == "ip4")
        && let Ok(v4) = ip4_raw.trim().parse::<Ipv4Addr>()
        && advertise::usable(IpAddr::V4(v4))
    {
        addr_str = v4.to_string();
    }

    MachineCard::from_mdns_txt(
        &instance_id,
        &addr_str,
        u64::from(info.get_port()),
        &txt_pairs,
    )
}

pub(crate) fn extract_instance_id(fullname: &str, service_type: &str) -> String {
    let lower_full = fullname.to_ascii_lowercase();
    for candidate in [service_type, S2_MDNS_SERVICE_TYPE] {
        let suffix = format!(".{}", candidate.to_ascii_lowercase());
        if lower_full.ends_with(&suffix) && fullname.len() > suffix.len() {
            let end = fullname.len() - suffix.len();
            return fullname[..end].trim().to_owned();
        }
    }

    fullname
        .split('.')
        .next()
        .unwrap_or(fullname)
        .trim()
        .to_owned()
}

pub(crate) fn select_preferred_address(info: &ServiceInfo) -> Option<String> {
    info.get_addresses()
        .iter()
        .copied()
        .filter(|ip| advertise::usable(*ip))
        .min()
        .map(|ip| ip.to_string())
}
