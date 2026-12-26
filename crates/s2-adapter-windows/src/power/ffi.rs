use super::{format_mac_if_valid, ipv4_subnet_broadcast};
use crate::win32_util::{OwnedRegKey, from_pwstr, to_wide};
use s2_spec::WolNicInfo;
use std::net::Ipv4Addr;
use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
    IF_TYPE_ETHERNET_CSMACD, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{AF_INET, AF_UNSPEC, SOCKADDR_IN};
use windows::Win32::System::Power::{IsPwrSuspendAllowed, SetSuspendState};
use windows::Win32::System::Registry::{HKEY, KEY_READ, RegOpenKeyExW};
use windows::core::PCWSTR;

pub(super) fn reg_key_exists(root: HKEY, subkey: &str) -> bool {
    let subkey_w = to_wide(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: `subkey_w` is NUL-terminated UTF-16; `hkey` receives the opened handle.
    let status = unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    };
    if status.is_ok() {
        let _guard = OwnedRegKey(hkey);
        true
    } else {
        false
    }
}

pub(super) fn is_pwr_suspend_allowed() -> bool {
    // SAFETY: `IsPwrSuspendAllowed` takes no arguments and has no preconditions.
    unsafe { IsPwrSuspendAllowed() }
}

pub(super) fn set_suspend_state(hibernate: bool, force: bool, disable_wake: bool) -> bool {
    // SAFETY: `SetSuspendState` takes three plain boolean parameters.
    unsafe { SetSuspendState(hibernate, force, disable_wake) }
}

pub(super) fn enumerate_wol_nics() -> Vec<WolNicInfo> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buf: Vec<u8> = Vec::new();

    let mut ok = false;
    for _ in 0..4 {
        buf.resize(size as usize, 0);
        // SAFETY: `buf` has length `size`; `GetAdaptersAddresses` writes at most `size` bytes
        // or returns `ERROR_BUFFER_OVERFLOW` with the required byte count in `size`.
        let ret = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC.0),
                flags,
                None,
                Some(buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                &mut size,
            )
        };
        if ret == NO_ERROR.0 {
            ok = true;
            break;
        }
        if ret != ERROR_BUFFER_OVERFLOW.0 || size == 0 {
            return Vec::new();
        }
    }
    if !ok {
        return Vec::new();
    }

    // `(priority_tuple, WolNicInfo)` so active wired LAN NICs sort before idle/Wi-Fi adapters.
    let mut ranked: Vec<((u8, u8, u8), WolNicInfo)> = Vec::new();
    let mut cur: *const IP_ADAPTER_ADDRESSES_LH = buf.as_ptr().cast();

    while !cur.is_null() {
        // SAFETY: `cur` walks the valid linked list inside `buf` populated by `GetAdaptersAddresses`.
        let adapter = unsafe { &*cur };
        cur = adapter.Next;

        if adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK || adapter.IfType == IF_TYPE_TUNNEL {
            continue;
        }

        let phys_len = adapter.PhysicalAddressLength as usize;
        if phys_len != 6 || phys_len > adapter.PhysicalAddress.len() {
            continue;
        }
        let Some(mac) = format_mac_if_valid(&adapter.PhysicalAddress[..6]) else {
            continue;
        };

        // SAFETY: `FriendlyName` and `Description` are valid NUL-terminated UTF-16 pointers
        // (or null) owned by `buf`.
        let friendly = unsafe { from_pwstr(adapter.FriendlyName) };
        let desc = unsafe { from_pwstr(adapter.Description) };
        let interface = if !friendly.trim().is_empty() {
            friendly.trim().to_owned()
        } else if !desc.trim().is_empty() {
            desc.trim().to_owned()
        } else {
            continue;
        };

        // Extract directed IPv4 subnet broadcast from unicast IPv4 + OnLinkPrefixLength.
        let mut best_broadcast: Option<String> = None;
        let mut fallback_broadcast: Option<String> = None;
        let mut ucur = adapter.FirstUnicastAddress;
        while !ucur.is_null() {
            // SAFETY: `ucur` walks the valid unicast linked list inside `buf`.
            let uni = unsafe { &*ucur };
            ucur = uni.Next;

            let sa = uni.Address.lpSockaddr;
            if sa.is_null() {
                continue;
            }
            // SAFETY: `sa` points to a valid `SOCKADDR` populated by IP Helper.
            let family = unsafe { (*sa).sa_family };
            if family == AF_INET {
                // SAFETY: `sa_family == AF_INET` guarantees `sa` points to a valid `SOCKADDR_IN`.
                let sin = unsafe { &*(sa.cast::<SOCKADDR_IN>()) };
                // SAFETY: `S_un.S_addr` is a 4-byte IPv4 address in network byte order.
                let raw_addr = unsafe { sin.sin_addr.S_un.S_addr };
                let ipv4 = Ipv4Addr::from(raw_addr.to_ne_bytes());
                if ipv4.is_loopback() || ipv4.is_unspecified() {
                    continue;
                }
                if let Some(bcast) = ipv4_subnet_broadcast(ipv4, uni.OnLinkPrefixLength) {
                    if ipv4.is_link_local() {
                        if fallback_broadcast.is_none() {
                            fallback_broadcast = Some(bcast.to_string());
                        }
                    } else if best_broadcast.is_none() {
                        best_broadcast = Some(bcast.to_string());
                    }
                }
            }
        }

        let ipv4_broadcast = best_broadcast.or(fallback_broadcast);
        let is_up = adapter.OperStatus == IfOperStatusUp;
        let is_wired = adapter.IfType == IF_TYPE_ETHERNET_CSMACD;
        let rank = (
            u8::from(!is_up),
            u8::from(ipv4_broadcast.is_none()),
            u8::from(!is_wired),
        );

        let detail = if desc.trim().is_empty() {
            Some(if is_up { "up".into() } else { "down".into() })
        } else {
            Some(format!(
                "{} ({})",
                desc.trim(),
                if is_up { "up" } else { "down" }
            ))
        };

        ranked.push((
            rank,
            WolNicInfo {
                interface,
                mac,
                ipv4_broadcast,
                wol_capable: None,
                wol_enabled: None,
                detail,
            },
        ));
    }

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.interface.cmp(&b.1.interface))
    });
    ranked.into_iter().map(|(_, nic)| nic).collect()
}
