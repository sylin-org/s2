use crate::processes::pid_name_map;
use s2_engine::S2Error;
use s2_spec::{RawSocketAtom, SocketBinding, SocketProto, SocketState};
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID,
    MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_UDP6ROW_OWNER_PID, MIB_UDP6TABLE_OWNER_PID,
    MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    UDP_TABLE_OWNER_PID,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};

struct SocketCollector<'a> {
    pid_names: &'a HashMap<u32, String>,
    seen: HashSet<(u8, String, u64, Option<u64>)>,
    out: Vec<SocketBinding>,
}

impl<'a> SocketCollector<'a> {
    fn new(pid_names: &'a HashMap<u32, String>) -> Self {
        Self {
            pid_names,
            seen: HashSet::new(),
            out: Vec::new(),
        }
    }

    fn push(
        &mut self,
        protocol: SocketProto,
        local_addr: String,
        port: u16,
        state: SocketState,
        pid: u32,
    ) {
        let proto_tag = match protocol {
            SocketProto::tcp => 0u8,
            SocketProto::udp => 1u8,
        };
        let port_u64 = port as u64;
        let (pid_opt, process_name) = if let Some(name) = self.pid_names.get(&pid) {
            (Some(pid as u64), name.clone())
        } else if pid == 0 {
            (None, "unknown".into())
        } else if pid == 4 {
            (Some(4), "System".into())
        } else {
            (Some(pid as u64), format!("pid:{pid}"))
        };

        if !self.seen.insert((proto_tag, local_addr.clone(), port_u64, pid_opt)) {
            return;
        }

        self.out.push(SocketBinding::from_atom(RawSocketAtom {
            protocol,
            local_addr,
            port: port_u64,
            state,
            pid: pid_opt,
            process_name,
        }));
    }
}

pub fn collect_sockets() -> Result<Vec<SocketBinding>, S2Error> {
    let pid_names = pid_name_map();
    let mut collector = SocketCollector::new(&pid_names);

    collect_tcp_v4(&mut collector);
    collect_tcp_v6(&mut collector);
    collect_udp_v4(&mut collector);
    collect_udp_v6(&mut collector);

    Ok(collector.out)
}

#[inline]
pub(crate) fn decode_win32_port(raw: u32) -> u16 {
    u16::from_be((raw & 0xFFFF) as u16)
}

#[inline]
pub(crate) fn decode_win32_ipv4(raw: u32) -> Ipv4Addr {
    Ipv4Addr::from(raw.to_ne_bytes())
}

fn fetch_tcp_table_buf(af: u32) -> Option<Vec<u8>> {
    let mut size: u32 = 0;
    let _ = unsafe {
        GetExtendedTcpTable(None, &mut size, false, af, TCP_TABLE_OWNER_PID_LISTENER, 0)
    };
    if size == 0 {
        return None;
    }

    for _ in 0..3 {
        let mut buf = vec![0u8; size as usize];
        let ret = unsafe {
            GetExtendedTcpTable(
                Some(buf.as_mut_ptr().cast()),
                &mut size,
                false,
                af,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if ret == NO_ERROR.0 {
            return Some(buf);
        }
        if ret != ERROR_INSUFFICIENT_BUFFER.0 {
            return None;
        }
    }
    None
}

fn fetch_udp_table_buf(af: u32) -> Option<Vec<u8>> {
    let mut size: u32 = 0;
    let _ = unsafe { GetExtendedUdpTable(None, &mut size, false, af, UDP_TABLE_OWNER_PID, 0) };
    if size == 0 {
        return None;
    }

    for _ in 0..3 {
        let mut buf = vec![0u8; size as usize];
        let ret = unsafe {
            GetExtendedUdpTable(
                Some(buf.as_mut_ptr().cast()),
                &mut size,
                false,
                af,
                UDP_TABLE_OWNER_PID,
                0,
            )
        };
        if ret == NO_ERROR.0 {
            return Some(buf);
        }
        if ret != ERROR_INSUFFICIENT_BUFFER.0 {
            return None;
        }
    }
    None
}

fn collect_tcp_v4(collector: &mut SocketCollector<'_>) {
    let Some(buf) = fetch_tcp_table_buf(AF_INET.0 as u32) else {
        return;
    };
    if buf.len() < std::mem::size_of::<u32>() {
        return;
    }
    let table = buf.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
    let count = unsafe { (*table).dwNumEntries as usize };
    let header_off = std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table);
    let max_fit = buf
        .len()
        .saturating_sub(header_off)
        / std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
    let safe_count = count.min(max_fit);

    let rows_ptr = unsafe { std::ptr::addr_of!((*table).table).cast::<MIB_TCPROW_OWNER_PID>() };
    let rows = unsafe { std::slice::from_raw_parts(rows_ptr, safe_count) };

    for row in rows {
        let addr = decode_win32_ipv4(row.dwLocalAddr).to_string();
        let port = decode_win32_port(row.dwLocalPort);
        collector.push(
            SocketProto::tcp,
            addr,
            port,
            SocketState::listen,
            row.dwOwningPid,
        );
    }
}

fn collect_tcp_v6(collector: &mut SocketCollector<'_>) {
    let Some(buf) = fetch_tcp_table_buf(AF_INET6.0 as u32) else {
        return;
    };
    if buf.len() < std::mem::size_of::<u32>() {
        return;
    }
    let table = buf.as_ptr().cast::<MIB_TCP6TABLE_OWNER_PID>();
    let count = unsafe { (*table).dwNumEntries as usize };
    let header_off = std::mem::offset_of!(MIB_TCP6TABLE_OWNER_PID, table);
    let max_fit = buf
        .len()
        .saturating_sub(header_off)
        / std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>();
    let safe_count = count.min(max_fit);

    let rows_ptr = unsafe { std::ptr::addr_of!((*table).table).cast::<MIB_TCP6ROW_OWNER_PID>() };
    let rows = unsafe { std::slice::from_raw_parts(rows_ptr, safe_count) };

    for row in rows {
        let addr = Ipv6Addr::from(row.ucLocalAddr).to_string();
        let port = decode_win32_port(row.dwLocalPort);
        collector.push(
            SocketProto::tcp,
            addr,
            port,
            SocketState::listen,
            row.dwOwningPid,
        );
    }
}

fn collect_udp_v4(collector: &mut SocketCollector<'_>) {
    let Some(buf) = fetch_udp_table_buf(AF_INET.0 as u32) else {
        return;
    };
    if buf.len() < std::mem::size_of::<u32>() {
        return;
    }
    let table = buf.as_ptr().cast::<MIB_UDPTABLE_OWNER_PID>();
    let count = unsafe { (*table).dwNumEntries as usize };
    let header_off = std::mem::offset_of!(MIB_UDPTABLE_OWNER_PID, table);
    let max_fit = buf
        .len()
        .saturating_sub(header_off)
        / std::mem::size_of::<MIB_UDPROW_OWNER_PID>();
    let safe_count = count.min(max_fit);

    let rows_ptr = unsafe { std::ptr::addr_of!((*table).table).cast::<MIB_UDPROW_OWNER_PID>() };
    let rows = unsafe { std::slice::from_raw_parts(rows_ptr, safe_count) };

    for row in rows {
        let addr = decode_win32_ipv4(row.dwLocalAddr).to_string();
        let port = decode_win32_port(row.dwLocalPort);
        collector.push(
            SocketProto::udp,
            addr,
            port,
            SocketState::bound,
            row.dwOwningPid,
        );
    }
}

fn collect_udp_v6(collector: &mut SocketCollector<'_>) {
    let Some(buf) = fetch_udp_table_buf(AF_INET6.0 as u32) else {
        return;
    };
    if buf.len() < std::mem::size_of::<u32>() {
        return;
    }
    let table = buf.as_ptr().cast::<MIB_UDP6TABLE_OWNER_PID>();
    let count = unsafe { (*table).dwNumEntries as usize };
    let header_off = std::mem::offset_of!(MIB_UDP6TABLE_OWNER_PID, table);
    let max_fit = buf
        .len()
        .saturating_sub(header_off)
        / std::mem::size_of::<MIB_UDP6ROW_OWNER_PID>();
    let safe_count = count.min(max_fit);

    let rows_ptr = unsafe { std::ptr::addr_of!((*table).table).cast::<MIB_UDP6ROW_OWNER_PID>() };
    let rows = unsafe { std::slice::from_raw_parts(rows_ptr, safe_count) };

    for row in rows {
        let addr = Ipv6Addr::from(row.ucLocalAddr).to_string();
        let port = decode_win32_port(row.dwLocalPort);
        collector.push(
            SocketProto::udp,
            addr,
            port,
            SocketState::bound,
            row.dwOwningPid,
        );
    }
}
