//! Verify the peer of an established loopback connection before handing
//! read-only queries to the elevated S² instance.
use crate::{
    sockets::{decode_win32_ipv4, decode_win32_port},
    win32_util::OwnedHandle,
};
use std::net::{Ipv4Addr, SocketAddr};
use windows::{
    Win32::{
        Foundation::HANDLE,
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS,
        },
        Networking::WinSock::AF_INET,
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::Threading::{
            OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
    },
    core::PWSTR,
};

fn peer_pid(client: u16, server: u16) -> Option<u32> {
    let mut size = 0;
    // SAFETY: GetExtendedTcpTable fills a word-aligned buffer, followed by
    // count fixed-size rows. Check the returned byte range before iteration.
    unsafe {
        GetExtendedTcpTable(
            None,
            &mut size,
            false,
            AF_INET.0.into(),
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        );
        if !(4..=16_777_216).contains(&size) {
            return None;
        }
        let mut rows = vec![0u32; (size as usize).div_ceil(4)];
        if GetExtendedTcpTable(
            Some(rows.as_mut_ptr().cast()),
            &mut size,
            false,
            AF_INET.0.into(),
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        ) != 0
        {
            return None;
        }
        let count = rows[0] as usize;
        if count > (size as usize).saturating_sub(4) / size_of::<MIB_TCPROW_OWNER_PID>() {
            return None;
        }
        let table =
            std::slice::from_raw_parts(rows.as_ptr().add(1).cast::<MIB_TCPROW_OWNER_PID>(), count);
        let mut found = table.iter().filter(|r| {
            r.dwState == 5
                && decode_win32_port(r.dwLocalPort) == server
                && decode_win32_port(r.dwRemotePort) == client
                && decode_win32_ipv4(r.dwLocalAddr) == Ipv4Addr::LOCALHOST
                && decode_win32_ipv4(r.dwRemoteAddr) == Ipv4Addr::LOCALHOST
        });
        let pid = found.next()?.dwOwningPid;
        found.next().is_none().then_some(pid)
    }
}

pub fn verified(client: SocketAddr, server: u16) -> bool {
    if client.ip() != Ipv4Addr::LOCALHOST {
        return false;
    }
    let Some(pid) = peer_pid(client.port(), server) else {
        return false;
    };
    if pid == std::process::id() {
        return false;
    }
    let Ok(expected) = std::env::current_exe() else {
        return false;
    };
    // SAFETY: hold both handles through the second endpoint check. The
    // buffers match the respective API's element and byte counts.
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let process = OwnedHandle(handle);
        let mut image = [0u16; 32768];
        let mut len = image.len() as u32;
        if QueryFullProcessImageNameW(
            process.raw(),
            PROCESS_NAME_WIN32,
            PWSTR(image.as_mut_ptr()),
            &mut len,
        )
        .is_err()
            || !String::from_utf16_lossy(&image[..len as usize])
                .eq_ignore_ascii_case(&expected.to_string_lossy())
        {
            return false;
        }
        let mut raw = HANDLE::default();
        if OpenProcessToken(process.raw(), TOKEN_QUERY, &mut raw).is_err() {
            return false;
        }
        let token = OwnedHandle(raw);
        let mut elevated = TOKEN_ELEVATION::default();
        let mut used = 0;
        GetTokenInformation(
            token.raw(),
            TokenElevation,
            Some(std::ptr::from_mut(&mut elevated).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut used,
        )
        .is_ok()
            && elevated.TokenIsElevated != 0
            && peer_pid(client.port(), server) == Some(pid)
    }
}
