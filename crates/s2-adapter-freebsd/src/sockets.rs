use crate::cmd::{CMD_TIMEOUT, run_cmd_capture};
use s2_engine::S2Error;
use s2_spec::{RawSocketAtom, SocketBinding, SocketProto, SocketState};
use std::collections::HashSet;
use std::net::Ipv6Addr;

fn parse_sockstat_proto(proto: &str) -> Option<(SocketProto, bool)> {
    match proto.to_ascii_lowercase().as_str() {
        "tcp4" => Some((SocketProto::tcp, false)),
        "tcp6" | "tcp46" => Some((SocketProto::tcp, true)),
        "udp4" => Some((SocketProto::udp, false)),
        "udp6" | "udp46" => Some((SocketProto::udp, true)),
        _ => None,
    }
}

fn parse_sockstat_local_addr(raw: &str, is_ipv6: bool) -> Option<(String, u64)> {
    let trimmed = raw.trim();
    let (addr_raw, port_raw) = trimmed.rsplit_once(':')?;
    if port_raw == "*" {
        return None;
    }
    let port = port_raw.parse::<u64>().ok()?;
    let addr_clean = addr_raw.trim().trim_matches(['[', ']']);

    let local_addr = if addr_clean == "*" {
        if is_ipv6 {
            "::".to_owned()
        } else {
            "0.0.0.0".to_owned()
        }
    } else if is_ipv6 {
        if let Ok(v6) = addr_clean.parse::<Ipv6Addr>() {
            if let Some(v4) = v6.to_ipv4_mapped() {
                v4.to_string()
            } else {
                v6.to_string()
            }
        } else {
            addr_clean.to_owned()
        }
    } else {
        addr_clean.to_owned()
    };

    Some((local_addr, port))
}

/// Parses FreeBSD `sockstat -46l` (listening) or `sockstat -46c` (connected) output into [`SocketBinding`]s.
pub fn parse_sockstat_output(output: &str, is_listening: bool) -> Vec<SocketBinding> {
    let mut bindings = Vec::new();
    let mut seen_ids = HashSet::new();

    for line in output.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 7 {
            continue;
        }
        // Columns: USER COMMAND PID FD PROTO LOCAL ADDRESS FOREIGN ADDRESS
        let command = cols[1];
        let pid_str = cols[2];
        let proto_str = cols[4];
        let local_str = cols[5];

        let Some((protocol, is_ipv6)) = parse_sockstat_proto(proto_str) else {
            continue;
        };
        let Some((local_addr, port)) = parse_sockstat_local_addr(local_str, is_ipv6) else {
            continue;
        };
        if port == 0 {
            continue;
        }

        let state = if is_listening {
            match protocol {
                SocketProto::tcp => SocketState::listen,
                SocketProto::udp => SocketState::bound,
            }
        } else {
            SocketState::established
        };

        let pid = pid_str.parse::<u64>().ok();
        let process_name = if command == "?" || command.is_empty() {
            if pid.is_some() {
                "unknown".to_owned()
            } else {
                "unprivileged".to_owned()
            }
        } else {
            command.to_owned()
        };

        let binding = SocketBinding::from_atom(RawSocketAtom {
            protocol,
            local_addr,
            port,
            state,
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

/// Combines listening (`sockstat -46l`) and connected (`sockstat -46c`) sockets without duplicates.
pub fn merge_sockstat_tables(listen_out: &str, conn_out: &str) -> Vec<SocketBinding> {
    let mut merged = parse_sockstat_output(listen_out, true);
    let mut seen: HashSet<String> = merged.iter().map(|b| b.id.clone()).collect();

    for binding in parse_sockstat_output(conn_out, false) {
        if seen.insert(binding.id.clone()) {
            merged.push(binding);
        }
    }

    merged.sort_by(|a, b| a.port.cmp(&b.port).then_with(|| a.id.cmp(&b.id)));
    merged
}

/// Reads live FreeBSD IPv4/IPv6 sockets via `sockstat -46l` and `sockstat -46c`.
pub fn read_sockets() -> Result<Vec<SocketBinding>, S2Error> {
    let listen_out = run_cmd_capture("sockstat", &["-46l"], CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to execute `sockstat -46l`: {e}")))?;
    if !listen_out.success && listen_out.stdout.is_empty() {
        return Err(S2Error::Adapter(format!(
            "`sockstat -46l` failed: {}",
            listen_out.stderr_string().trim()
        )));
    }

    let conn_out = run_cmd_capture("sockstat", &["-46c"], CMD_TIMEOUT)
        .ok()
        .filter(|o| o.success || !o.stdout.is_empty())
        .map(|o| o.stdout_string())
        .unwrap_or_default();

    Ok(merge_sockstat_tables(
        &listen_out.stdout_string(),
        &conn_out,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use s2_spec::ExposureScope;

    const FREEBSD_SOCKSTAT_LISTEN: &str = "\
USER     COMMAND    PID   FD PROTO  LOCAL ADDRESS         FOREIGN ADDRESS
root     koi        18729  9 udp4   127.0.0.1:53          *:*
root     sshd        2753  6 tcp6   *:22                  *:*
root     sshd        2753  7 tcp4   *:22                  *:*
admin    s2          4100  5 tcp4   192.168.1.50:7722     *:*
";

    const FREEBSD_SOCKSTAT_CONN: &str = "\
USER     COMMAND    PID   FD PROTO  LOCAL ADDRESS         FOREIGN ADDRESS
root     sshd        9910  4 tcp4   192.168.1.50:22       192.168.1.10:51234
";

    #[test]
    fn parses_freebsd_sockstat_listen_and_connected_tables() {
        let sockets = merge_sockstat_tables(FREEBSD_SOCKSTAT_LISTEN, FREEBSD_SOCKSTAT_CONN);
        assert_eq!(sockets.len(), 5);

        let dns = sockets.iter().find(|s| s.port == 53).expect("koi dns");
        assert_eq!(dns.protocol, SocketProto::udp);
        assert_eq!(dns.local_addr, "127.0.0.1");
        assert_eq!(dns.exposure, ExposureScope::loopback);
        assert_eq!(dns.state, SocketState::bound);
        assert_eq!(dns.pid, Some(18_729));
        assert_eq!(dns.process_name, "koi");

        let ssh_v4 = sockets
            .iter()
            .find(|s| s.port == 22 && s.local_addr == "0.0.0.0")
            .expect("ssh v4");
        assert_eq!(ssh_v4.protocol, SocketProto::tcp);
        assert_eq!(ssh_v4.exposure, ExposureScope::wildcard);
        assert_eq!(ssh_v4.state, SocketState::listen);
        assert_eq!(ssh_v4.pid, Some(2_753));
        assert_eq!(ssh_v4.process_name, "sshd");

        let ssh_v6 = sockets
            .iter()
            .find(|s| s.port == 22 && s.local_addr == "::")
            .expect("ssh v6");
        assert_eq!(ssh_v6.exposure, ExposureScope::wildcard);
        assert_eq!(ssh_v6.state, SocketState::listen);

        let s2 = sockets.iter().find(|s| s.port == 7722).expect("s2");
        assert_eq!(s2.exposure, ExposureScope::lan);
        assert_eq!(s2.pid, Some(4_100));

        let est = sockets
            .iter()
            .find(|s| s.state == SocketState::established)
            .expect("established ssh");
        assert_eq!(est.pid, Some(9_910));
        assert_eq!(est.local_addr, "192.168.1.50");
    }
}
