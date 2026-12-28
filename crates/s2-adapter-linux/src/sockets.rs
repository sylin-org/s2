use s2_engine::S2Error;
use s2_spec::{RawSocketAtom, SocketBinding, SocketProto, SocketState};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawProcNetEntry {
    pub protocol: SocketProto,
    pub local_addr: String,
    pub port: u64,
    pub state: SocketState,
    pub inode: u64,
}

/// Decodes an 8-hex-digit little-endian IPv4 address from `/proc/net/tcp` or `/proc/net/udp`.
/// Example: `"0100007F"` -> `"127.0.0.1"`, `"00000000"` -> `"0.0.0.0"`.
pub fn decode_proc_ipv4_hex(hex: &str) -> Option<String> {
    if hex.len() != 8 {
        return None;
    }
    let word = u32::from_str_radix(hex, 16).ok()?;
    let bytes = word.to_le_bytes();
    Some(Ipv4Addr::from(bytes).to_string())
}

/// Decodes a 32-hex-digit IPv6 address (four 32-bit little-endian words) from `/proc/net/tcp6` or `udp6`.
/// IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) are normalized to canonical IPv4 so exposure classification
/// recognizes loopback/LAN accurately.
pub fn decode_proc_ipv6_hex(hex: &str) -> Option<String> {
    if hex.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 16];
    for chunk_idx in 0..4 {
        let start = chunk_idx * 8;
        let word = u32::from_str_radix(&hex[start..start + 8], 16).ok()?;
        let le = word.to_le_bytes();
        bytes[chunk_idx * 4..chunk_idx * 4 + 4].copy_from_slice(&le);
    }
    let addr = Ipv6Addr::from(bytes);
    if let Some(v4) = addr.to_ipv4_mapped() {
        Some(v4.to_string())
    } else {
        Some(addr.to_string())
    }
}

/// Parses `/proc/net/tcp`, `/proc/net/tcp6`, `/proc/net/udp`, or `/proc/net/udp6`.
pub fn parse_proc_net_table(
    content: &str,
    protocol: SocketProto,
    is_ipv6: bool,
) -> Vec<RawProcNetEntry> {
    let mut entries = Vec::new();

    for line in content.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        let Some((addr_hex, port_hex)) = cols[1].split_once(':') else {
            continue;
        };
        let Ok(port) = u16::from_str_radix(port_hex, 16) else {
            continue;
        };
        let local_addr = if is_ipv6 {
            decode_proc_ipv6_hex(addr_hex)
        } else {
            decode_proc_ipv4_hex(addr_hex)
        };
        let Some(local_addr) = local_addr else {
            continue;
        };

        let state_code = u8::from_str_radix(cols[3], 16).unwrap_or(0);
        let state = match (protocol, state_code) {
            (SocketProto::tcp, 0x0A) => SocketState::listen,
            (SocketProto::tcp, 0x01) => SocketState::established,
            (SocketProto::udp, 0x07) => SocketState::bound,
            (SocketProto::udp, 0x01) => SocketState::established,
            _ => SocketState::other,
        };

        // Keep listening, bound UDP (port > 0), and established sockets; skip transient TIME_WAIT/CLOSE_WAIT noise.
        let keep = match state {
            SocketState::listen | SocketState::established => true,
            SocketState::bound => port > 0,
            SocketState::other => false,
        };
        if !keep {
            continue;
        }

        let inode = cols[9].parse::<u64>().unwrap_or(0);
        entries.push(RawProcNetEntry {
            protocol,
            local_addr,
            port: u64::from(port),
            state,
            inode,
        });
    }

    entries
}

/// Extracts a socket inode number from a `/proc/[pid]/fd/*` symlink target like `"socket:[123456]"`.
pub fn parse_socket_inode_link(target: &str) -> Option<u64> {
    let rest = target.strip_prefix("socket:[")?.strip_suffix(']')?;
    rest.parse::<u64>().ok()
}

/// Correlates parsed `/proc/net/*` socket rows with `inode -> (pid, process_name)` and builds `SocketBinding`s.
pub fn bind_sockets_with_inodes(
    entries: Vec<RawProcNetEntry>,
    inode_map: &HashMap<u64, (u64, String)>,
) -> Vec<SocketBinding> {
    let mut bindings = Vec::with_capacity(entries.len());
    let mut seen_ids = HashSet::new();

    for entry in entries {
        let (pid, process_name) = if entry.inode > 0 {
            match inode_map.get(&entry.inode) {
                Some((p, name)) => (Some(*p), name.clone()),
                None => (None, "unprivileged".to_owned()),
            }
        } else {
            (None, "unprivileged".to_owned())
        };

        let binding = SocketBinding::from_atom(RawSocketAtom {
            protocol: entry.protocol,
            local_addr: entry.local_addr,
            port: entry.port,
            state: entry.state,
            pid,
            process_name,
        });

        if seen_ids.insert(binding.id.clone()) {
            bindings.push(binding);
        }
    }

    bindings.sort_by(|a, b| a.port.cmp(&b.port).then_with(|| a.id.cmp(&b.id)));
    bindings
}

/// Scans `/proc/[pid]/fd/*` symlinks to map socket inodes to owning `(pid, comm)`.
fn scan_proc_socket_inodes(proc_root: &Path) -> HashMap<u64, (u64, String)> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir(proc_root) else {
        return map;
    };

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Ok(pid) = fname.to_string_lossy().parse::<u64>() else {
            continue;
        };
        let fd_dir = entry.path().join("fd");
        let Ok(fds) = fs::read_dir(&fd_dir) else {
            continue;
        };
        let mut comm: Option<String> = None;

        for fd in fds.flatten() {
            let Ok(target) = fs::read_link(fd.path()) else {
                continue;
            };
            let target_str = target.to_string_lossy();
            if let Some(inode) = parse_socket_inode_link(&target_str) {
                let proc_name = comm.get_or_insert_with(|| {
                    fs::read_to_string(entry.path().join("comm"))
                        .ok()
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "unknown".to_owned())
                });
                map.entry(inode).or_insert_with(|| (pid, proc_name.clone()));
            }
        }
    }

    map
}

/// Reads live Linux TCP/UDP IPv4/IPv6 sockets from `/proc/net/*` with PID/process correlation.
pub fn read_sockets() -> Result<Vec<SocketBinding>, S2Error> {
    let proc_root = Path::new("/proc");
    let inode_map = scan_proc_socket_inodes(proc_root);

    let mut all_entries = Vec::new();
    let tables = [
        ("/proc/net/tcp", SocketProto::tcp, false),
        ("/proc/net/tcp6", SocketProto::tcp, true),
        ("/proc/net/udp", SocketProto::udp, false),
        ("/proc/net/udp6", SocketProto::udp, true),
    ];

    let mut read_any = false;
    for (path, proto, is_v6) in tables {
        if let Ok(content) = fs::read_to_string(path) {
            read_any = true;
            all_entries.extend(parse_proc_net_table(&content, proto, is_v6));
        }
    }

    if !read_any {
        return Err(S2Error::Adapter(
            "failed to read any /proc/net/{tcp,tcp6,udp,udp6} tables".to_owned(),
        ));
    }

    Ok(bind_sockets_with_inodes(all_entries, &inode_map))
}

#[cfg(test)]
mod tests {
    use super::*;
    use s2_spec::ExposureScope;

    #[test]
    fn decodes_proc_net_tcp_hex_and_synthesizes_exposure() {
        let tcp_fixture = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1E2A 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 42001 1 0000000000000000 100 0 0 10 0
   1: 00000000:1538 00000000:0000 0A 00000000:00000000 00:00000000 00000000    70        0 42002 1 0000000000000000 100 0 0 10 0
   2: 0A01A8C0:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 42003 1 0000000000000000 100 0 0 10 0
   3: 0100007F:9999 0100007F:1E2A 06 00000000:00000000 00:00000000 00000000  1000        0 0 1 0000000000000000
";
        let entries = parse_proc_net_table(tcp_fixture, SocketProto::tcp, false);
        // Row 3 is TIME_WAIT (0x06), filtered out
        assert_eq!(entries.len(), 3);

        let mut inodes = HashMap::new();
        inodes.insert(42001, (1234, "s2".to_owned()));
        inodes.insert(42002, (2000, "postgres".to_owned()));
        inodes.insert(42003, (900, "sshd".to_owned()));

        let bindings = bind_sockets_with_inodes(entries, &inodes);
        assert_eq!(bindings.len(), 3);

        let ssh = bindings.iter().find(|b| b.port == 22).expect("ssh");
        assert_eq!(ssh.local_addr, "192.168.1.10");
        assert_eq!(ssh.exposure, ExposureScope::lan);
        assert_eq!(ssh.pid, Some(900));
        assert_eq!(ssh.process_name, "sshd");

        let pg = bindings.iter().find(|b| b.port == 5432).expect("pg");
        assert_eq!(pg.local_addr, "0.0.0.0");
        assert_eq!(pg.state, SocketState::listen);
        assert_eq!(pg.exposure, ExposureScope::wildcard);
        assert_eq!(pg.pid, Some(2000));
        assert_eq!(pg.process_name, "postgres");

        let s2 = bindings.iter().find(|b| b.port == 7722).expect("s2");
        assert_eq!(s2.local_addr, "127.0.0.1");
        assert_eq!(s2.state, SocketState::listen);
        assert_eq!(s2.exposure, ExposureScope::loopback);
        assert_eq!(s2.pid, Some(1234));

        // Verify honest unprivileged attribution when inode is hidden from /proc/<pid>/fd/*
        let unpriv_entries = parse_proc_net_table(tcp_fixture, SocketProto::tcp, false);
        let unpriv_bindings = bind_sockets_with_inodes(unpriv_entries, &HashMap::new());
        let unpriv_ssh = unpriv_bindings
            .iter()
            .find(|b| b.port == 22)
            .expect("unpriv ssh");
        assert_eq!(unpriv_ssh.pid, None);
        assert_eq!(unpriv_ssh.process_name, "unprivileged");
        assert!(unpriv_ssh.id.ends_with("-unpriv"));
    }

    #[test]
    fn decodes_ipv6_and_ipv4_mapped_addresses_and_inode_links() {
        assert_eq!(
            decode_proc_ipv6_hex("00000000000000000000000000000000").as_deref(),
            Some("::")
        );
        assert_eq!(
            decode_proc_ipv6_hex("00000000000000000000000001000000").as_deref(),
            Some("::1")
        );
        assert_eq!(
            decode_proc_ipv6_hex("0000000000000000FFFF00000100007F").as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(parse_socket_inode_link("socket:[987654]"), Some(987_654));
        assert_eq!(parse_socket_inode_link("pipe:[12345]"), None);
    }
}
