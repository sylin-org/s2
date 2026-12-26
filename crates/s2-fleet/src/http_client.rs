use s2_engine::S2Error;
use s2_spec::FleetFailureKind;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const READ_BUF_SIZE: usize = 8 * 1024;

/// Parsed endpoint components for a static peer URL (e.g. `http://192.168.1.50:7722`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedPeerUrl {
    pub host: String,
    pub port: u16,
    pub base_path: String,
}

/// Raw HTTP/1.1 response returned by the lightweight client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Parses an HTTP peer URL (`http://host:port` or `host:port`) into host, port, and optional base path.
pub fn parse_peer_url(raw: &str) -> Result<ParsedPeerUrl, S2Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(S2Error::Adapter("peer URL cannot be empty".to_owned()));
    }

    let (rest, default_port) = if let Some(after_scheme) = strip_prefix_ignore_ascii_case(trimmed, "http://") {
        (after_scheme, 80_u16)
    } else if let Some((scheme, _)) = trimmed.split_once("://") {
        return Err(S2Error::Adapter(format!(
            "unsupported peer URL scheme `{scheme}://` in `{trimmed}` (only `http://` is supported)"
        )));
    } else {
        (trimmed, 7722_u16)
    };

    let (authority, base_path) = match rest.find('/') {
        Some(idx) => {
            let path = rest[idx..].trim_end_matches('/').to_owned();
            (&rest[..idx], path)
        }
        None => (rest, String::new()),
    };

    if authority.is_empty() {
        return Err(S2Error::Adapter(format!(
            "missing host in peer URL `{trimmed}`"
        )));
    }

    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close_idx) = after_open.find(']') else {
            return Err(S2Error::Adapter(format!(
                "unterminated IPv6 literal in peer URL `{trimmed}`"
            )));
        };
        let host = &after_open[..close_idx];
        let after_close = &after_open[close_idx + 1..];
        let port = if after_close.is_empty() {
            default_port
        } else if let Some(port_str) = after_close.strip_prefix(':') {
            parse_port(port_str, trimmed)?
        } else {
            return Err(S2Error::Adapter(format!(
                "invalid authority `{authority}` in peer URL `{trimmed}`"
            )));
        };
        (host.to_owned(), port)
    } else if let Some((host_part, port_str)) = authority.rsplit_once(':') {
        let port = parse_port(port_str, trimmed)?;
        (host_part.to_owned(), port)
    } else {
        (authority.to_owned(), default_port)
    };

    if host.trim().is_empty() {
        return Err(S2Error::Adapter(format!(
            "empty host in peer URL `{trimmed}`"
        )));
    }

    Ok(ParsedPeerUrl {
        host,
        port,
        base_path,
    })
}

/// Sends a lightweight HTTP/1.1 `GET` request and returns the raw response bytes after validating 2xx.
pub fn http_get_bytes(
    host: &str,
    port: u16,
    path: &str,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<Vec<u8>, S2Error> {
    let resp = send_http_request(
        "GET",
        host,
        port,
        path,
        None,
        "application/x-x509-ca-cert, text/plain, */*",
        connect_timeout,
        read_timeout,
    )?;
    if !(200..300).contains(&resp.status) {
        let detail = extract_error_detail(&resp.body);
        return Err(S2Error::Adapter(format!(
            "peer {host}:{port} returned HTTP {}: {detail}",
            resp.status
        )));
    }
    Ok(resp.body)
}

/// Sends a lightweight HTTP/1.1 `GET` request and deserializes the JSON response body into `T`.
pub fn http_get_json<T: DeserializeOwned>(
    host: &str,
    port: u16,
    path: &str,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<T, S2Error> {
    let resp = send_http_request(
        "GET",
        host,
        port,
        path,
        None,
        "application/json",
        connect_timeout,
        read_timeout,
    )?;
    decode_json_response(host, port, resp)
}

/// Sends a lightweight HTTP/1.1 `POST` request with a JSON body and deserializes the JSON response into `T`.
pub fn http_post_json<B: Serialize, T: DeserializeOwned>(
    host: &str,
    port: u16,
    path: &str,
    body: &B,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<T, S2Error> {
    let payload = serde_json::to_vec(body)
        .map_err(|e| S2Error::Adapter(format!("failed to serialize peer request JSON: {e}")))?;
    let resp = send_http_request(
        "POST",
        host,
        port,
        path,
        Some(&payload),
        "application/json",
        connect_timeout,
        read_timeout,
    )?;
    decode_json_response(host, port, resp)
}

/// Sends a lightweight HTTP/1.1 `PUT` request with a JSON body and deserializes the JSON response into `Resp`.
pub fn http_put_json<Req: Serialize, Resp: DeserializeOwned>(
    host: &str,
    port: u16,
    path: &str,
    body: &Req,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<Resp, S2Error> {
    let payload = serde_json::to_vec(body)
        .map_err(|e| S2Error::Adapter(format!("failed to serialize peer request JSON: {e}")))?;
    let resp = send_http_request(
        "PUT",
        host,
        port,
        path,
        Some(&payload),
        "application/json",
        connect_timeout,
        read_timeout,
    )?;
    decode_json_response(host, port, resp)
}

/// Sends a lightweight HTTP/1.1 `DELETE` request and validates a 2xx status code.
pub fn http_delete(
    host: &str,
    port: u16,
    path: &str,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<HttpResponse, S2Error> {
    let resp = send_http_request(
        "DELETE",
        host,
        port,
        path,
        None,
        "application/json",
        connect_timeout,
        read_timeout,
    )?;
    if !(200..300).contains(&resp.status) {
        let detail = extract_error_detail(&resp.body);
        return Err(S2Error::Adapter(format!(
            "peer {host}:{port} returned HTTP {}: {detail}",
            resp.status
        )));
    }
    Ok(resp)
}

/// Sends a lightweight HTTP/1.1 `POST` request with a JSON body and deserializes the JSON response
/// into `T`, returning an explicit [`FleetFailureKind`] classification on error.
pub fn http_post_json_classified<B: Serialize, T: DeserializeOwned>(
    host: &str,
    port: u16,
    path: &str,
    body: &B,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<T, (FleetFailureKind, String)> {
    let payload = serde_json::to_vec(body).map_err(|e| {
        (
            FleetFailureKind::QueryError,
            format!("failed to serialize peer request JSON: {e}"),
        )
    })?;
    let resp = send_http_request_classified(
        "POST",
        host,
        port,
        path,
        Some(&payload),
        "application/json",
        connect_timeout,
        read_timeout,
    )?;
    decode_json_response_classified(host, port, resp)
}

pub(crate) fn classify_io_error(err: &std::io::Error) -> FleetFailureKind {
    match err.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => FleetFailureKind::Timeout,
        ErrorKind::ConnectionRefused
        | ErrorKind::HostUnreachable
        | ErrorKind::NetworkUnreachable
        | ErrorKind::AddrNotAvailable => FleetFailureKind::Unreachable,
        _ => FleetFailureKind::TransportError,
    }
}

pub(crate) fn classify_http_error(status: u16, body: &[u8]) -> (FleetFailureKind, String) {
    let detail = extract_error_detail(body);
    let body_kind = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("kind")
                .and_then(Value::as_str)
                .map(|s| s.to_ascii_lowercase())
        });
    let kind = match (status, body_kind.as_deref()) {
        (426, _) | (_, Some("unsupported_version")) => FleetFailureKind::UnsupportedVersion,
        (403, _) | (_, Some("policy_denied" | "read_only")) => FleetFailureKind::PolicyDenied,
        (408 | 504, _) => FleetFailureKind::Timeout,
        (501, _) | (_, Some("capability_unavailable")) => FleetFailureKind::CapabilityUnavailable,
        (400, _) | (_, Some("query" | "parse")) => FleetFailureKind::QueryError,
        (502 | 503, _) => FleetFailureKind::Unreachable,
        _ => FleetFailureKind::TransportError,
    };
    (kind, detail)
}

pub(crate) fn decode_json_response_classified<T: DeserializeOwned>(
    host: &str,
    port: u16,
    resp: HttpResponse,
) -> Result<T, (FleetFailureKind, String)> {
    if !(200..300).contains(&resp.status) {
        let (kind, detail) = classify_http_error(resp.status, &resp.body);
        return Err((
            kind,
            format!("peer {host}:{port} returned HTTP {}: {detail}", resp.status),
        ));
    }

    let body_slice = if resp.status == 204 || resp.body.iter().all(u8::is_ascii_whitespace) {
        b"null".as_slice()
    } else {
        resp.body.as_slice()
    };

    serde_json::from_slice(body_slice).map_err(|e| {
        (
            FleetFailureKind::InvalidResponse,
            format!("invalid JSON response from peer {host}:{port}: {e}"),
        )
    })
}

fn decode_json_response<T: DeserializeOwned>(
    host: &str,
    port: u16,
    resp: HttpResponse,
) -> Result<T, S2Error> {
    decode_json_response_classified(host, port, resp).map_err(|(_, msg)| S2Error::Adapter(msg))
}

pub(crate) fn extract_error_detail(body: &[u8]) -> String {
    if body.is_empty() {
        return "empty error body".to_owned();
    }

    if let Ok(err) = serde_json::from_slice::<S2Error>(body) {
        return err.to_string();
    }

    if let Ok(val) = serde_json::from_slice::<Value>(body) {
        if let Some(msg) = val.get("error").and_then(Value::as_str) {
            return msg.to_owned();
        }
        if let Some(msg) = val.get("message").and_then(Value::as_str) {
            return msg.to_owned();
        }
    }

    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        "empty error body".to_owned()
    } else if trimmed.chars().count() > 240 {
        let snippet: String = trimmed.chars().take(240).collect();
        format!("{snippet}...")
    } else {
        trimmed.to_owned()
    }
}

#[allow(clippy::too_many_arguments)]
fn send_http_request(
    method: &str,
    host: &str,
    port: u16,
    path: &str,
    body: Option<&[u8]>,
    accept: &str,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<HttpResponse, S2Error> {
    send_http_request_classified(
        method,
        host,
        port,
        path,
        body,
        accept,
        connect_timeout,
        read_timeout,
    )
    .map_err(|(_, msg)| S2Error::Adapter(msg))
}

#[allow(clippy::too_many_arguments)]
fn send_http_request_classified(
    method: &str,
    host: &str,
    port: u16,
    path: &str,
    body: Option<&[u8]>,
    accept: &str,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<HttpResponse, (FleetFailureKind, String)> {
    let mut stream = connect_with_timeout_classified(host, port, connect_timeout)?;
    stream.set_read_timeout(Some(read_timeout)).map_err(|e| {
        (
            classify_io_error(&e),
            format!("failed to set read timeout for {host}:{port}: {e}"),
        )
    })?;
    stream
        .set_write_timeout(Some(connect_timeout))
        .map_err(|e| {
            (
                classify_io_error(&e),
                format!("failed to set write timeout for {host}:{port}: {e}"),
            )
        })?;

    let host_header = format_host_header(host, port);
    let normalized_path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };

    let mut request = Vec::with_capacity(256 + body.map_or(0, <[u8]>::len));
    let header_block = match body {
        Some(payload) => format!(
            "{method} {normalized_path} HTTP/1.1\r\nHost: {host_header}\r\nAccept: {accept}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        ),
        None => format!(
            "{method} {normalized_path} HTTP/1.1\r\nHost: {host_header}\r\nAccept: {accept}\r\nConnection: close\r\n\r\n"
        ),
    };
    request.extend_from_slice(header_block.as_bytes());
    if let Some(payload) = body {
        request.extend_from_slice(payload);
    }

    stream.write_all(&request).map_err(|e| {
        (
            classify_io_error(&e),
            format!("failed to write HTTP request to {host}:{port}: {e}"),
        )
    })?;
    stream.flush().map_err(|e| {
        (
            classify_io_error(&e),
            format!("failed to flush HTTP request to {host}:{port}: {e}"),
        )
    })?;

    read_http_response_classified(&mut stream, host, port)
}

fn connect_with_timeout_classified(
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<TcpStream, (FleetFailureKind, String)> {
    let clean_host = host.trim().trim_matches(['[', ']']);
    let addrs: Vec<SocketAddr> = (clean_host, port)
        .to_socket_addrs()
        .map_err(|e| {
            (
                FleetFailureKind::Unreachable,
                format!("failed to resolve peer {host}:{port}: {e}"),
            )
        })?
        .collect();

    if addrs.is_empty() {
        return Err((
            FleetFailureKind::Unreachable,
            format!("peer {host}:{port} resolved to no socket addresses"),
        ));
    }

    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => return Ok(stream),
            Err(e) => last_err = Some(e),
        }
    }

    let (kind, err_msg) = match last_err {
        Some(e) => {
            let kind = match e.kind() {
                ErrorKind::TimedOut | ErrorKind::WouldBlock => FleetFailureKind::Timeout,
                _ => FleetFailureKind::Unreachable,
            };
            (kind, e.to_string())
        }
        None => (FleetFailureKind::Unreachable, "unknown error".to_owned()),
    };
    Err((
        kind,
        format!("failed to connect to peer {host}:{port}: {err_msg}"),
    ))
}

struct ParsedHeaders {
    status: u16,
    content_length: Option<usize>,
    chunked: bool,
}

pub(crate) fn read_http_response_classified(
    stream: &mut impl Read,
    host: &str,
    port: u16,
) -> Result<HttpResponse, (FleetFailureKind, String)> {
    let mut raw = Vec::with_capacity(4096);
    let mut scratch = [0_u8; READ_BUF_SIZE];

    let body_start = loop {
        if let Some(idx) = find_header_end(&raw) {
            break idx;
        }
        if raw.len() > MAX_HEADER_BYTES {
            return Err((
                FleetFailureKind::InvalidResponse,
                format!("peer {host}:{port} sent HTTP headers exceeding {MAX_HEADER_BYTES} bytes"),
            ));
        }
        let n = stream.read(&mut scratch).map_err(|e| {
            (
                classify_io_error(&e),
                format!("failed reading HTTP headers from {host}:{port}: {e}"),
            )
        })?;
        if n == 0 {
            return Err((
                FleetFailureKind::TransportError,
                format!("peer {host}:{port} closed connection before completing HTTP headers"),
            ));
        }
        raw.extend_from_slice(&scratch[..n]);
    };

    let headers = parse_headers(&raw[..body_start], host, port)
        .map_err(|e| (FleetFailureKind::InvalidResponse, e.to_string()))?;

    if headers.status == 204 || headers.status == 304 {
        return Ok(HttpResponse {
            status: headers.status,
            body: Vec::new(),
        });
    }

    if headers.chunked {
        loop {
            match decode_chunked(&raw[body_start..]) {
                ChunkedResult::Complete(decoded) => {
                    return Ok(HttpResponse {
                        status: headers.status,
                        body: decoded,
                    });
                }
                ChunkedResult::Incomplete => {
                    if raw.len() >= MAX_RESPONSE_BYTES {
                        return Err((
                            FleetFailureKind::InvalidResponse,
                            format!(
                                "chunked response from peer {host}:{port} exceeded {MAX_RESPONSE_BYTES} bytes"
                            ),
                        ));
                    }
                    let n = stream.read(&mut scratch).map_err(|e| {
                        (
                            classify_io_error(&e),
                            format!("failed reading chunked body from peer {host}:{port}: {e}"),
                        )
                    })?;
                    if n == 0 {
                        return Err((
                            FleetFailureKind::TransportError,
                            format!("peer {host}:{port} closed connection mid-chunk"),
                        ));
                    }
                    raw.extend_from_slice(&scratch[..n]);
                }
                ChunkedResult::Invalid(msg) => {
                    return Err((
                        FleetFailureKind::InvalidResponse,
                        format!("malformed chunked HTTP response from peer {host}:{port}: {msg}"),
                    ));
                }
            }
        }
    }

    if let Some(expected_len) = headers.content_length {
        if expected_len > MAX_RESPONSE_BYTES {
            return Err((
                FleetFailureKind::InvalidResponse,
                format!(
                    "peer {host}:{port} declared Content-Length {expected_len} exceeding {MAX_RESPONSE_BYTES} bytes"
                ),
            ));
        }
        while raw.len().saturating_sub(body_start) < expected_len {
            let n = stream.read(&mut scratch).map_err(|e| {
                (
                    classify_io_error(&e),
                    format!("failed reading HTTP body from peer {host}:{port}: {e}"),
                )
            })?;
            if n == 0 {
                return Err((
                    FleetFailureKind::TransportError,
                    format!(
                        "peer {host}:{port} truncated HTTP body (expected {expected_len} bytes, got {})",
                        raw.len().saturating_sub(body_start)
                    ),
                ));
            }
            raw.extend_from_slice(&scratch[..n]);
        }
        let end = body_start + expected_len;
        return Ok(HttpResponse {
            status: headers.status,
            body: raw[body_start..end].to_vec(),
        });
    }

    loop {
        if raw.len() >= MAX_RESPONSE_BYTES {
            return Err((
                FleetFailureKind::InvalidResponse,
                format!("response from peer {host}:{port} exceeded {MAX_RESPONSE_BYTES} bytes"),
            ));
        }
        let n = stream.read(&mut scratch).map_err(|e| {
            (
                classify_io_error(&e),
                format!("failed reading HTTP body to EOF from peer {host}:{port}: {e}"),
            )
        })?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&scratch[..n]);
    }

    Ok(HttpResponse {
        status: headers.status,
        body: raw[body_start..].to_vec(),
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn parse_headers(header_bytes: &[u8], host: &str, port: u16) -> Result<ParsedHeaders, S2Error> {
    let header_str = std::str::from_utf8(header_bytes).map_err(|e| {
        S2Error::Adapter(format!(
            "non-UTF-8 HTTP headers from peer {host}:{port}: {e}"
        ))
    })?;

    let mut lines = header_str.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split_ascii_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| {
            S2Error::Adapter(format!(
                "invalid HTTP status line `{status_line}` from peer {host}:{port}"
            ))
        })?;

    let mut content_length = None;
    let mut chunked = false;

    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let key = name.trim();
        let val = value.trim();
        if key.eq_ignore_ascii_case("transfer-encoding") {
            if val.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
        } else if key.eq_ignore_ascii_case("content-length")
            && let Ok(parsed) = val.parse::<usize>()
        {
            content_length = Some(parsed);
        }
    }

    Ok(ParsedHeaders {
        status,
        content_length,
        chunked,
    })
}

enum ChunkedResult {
    Complete(Vec<u8>),
    Incomplete,
    Invalid(String),
}

fn decode_chunked(data: &[u8]) -> ChunkedResult {
    let mut out = Vec::new();
    let mut cursor = 0_usize;

    loop {
        let Some(rel_crlf) = find_crlf(&data[cursor..]) else {
            return ChunkedResult::Incomplete;
        };
        let size_line = &data[cursor..cursor + rel_crlf];
        let Ok(size_str) = std::str::from_utf8(size_line) else {
            return ChunkedResult::Invalid("non-UTF-8 chunk size line".to_owned());
        };
        let size_hex = size_str
            .split(';')
            .next()
            .unwrap_or_default()
            .trim();
        let Ok(chunk_len) = usize::from_str_radix(size_hex, 16) else {
            return ChunkedResult::Invalid(format!("invalid hex chunk size `{size_hex}`"));
        };
        cursor += rel_crlf + 2;

        if chunk_len == 0 {
            // Optional trailer headers terminated by an empty line (`\r\n`).
            loop {
                let Some(trailer_crlf) = find_crlf(&data[cursor..]) else {
                    return ChunkedResult::Incomplete;
                };
                cursor += trailer_crlf + 2;
                if trailer_crlf == 0 {
                    return ChunkedResult::Complete(out);
                }
            }
        }

        if data.len().saturating_sub(cursor) < chunk_len + 2 {
            return ChunkedResult::Incomplete;
        }
        out.extend_from_slice(&data[cursor..cursor + chunk_len]);
        cursor += chunk_len;

        if &data[cursor..cursor + 2] != b"\r\n" {
            return ChunkedResult::Invalid("missing CRLF after chunk payload".to_owned());
        }
        cursor += 2;
    }
}

fn find_crlf(slice: &[u8]) -> Option<usize> {
    slice.windows(2).position(|w| w == b"\r\n")
}

fn format_host_header(host: &str, port: u16) -> String {
    let trimmed = host.trim().trim_matches(['[', ']']);
    if trimmed.contains(':') {
        format!("[{trimmed}]:{port}")
    } else {
        format!("{trimmed}:{port}")
    }
}

fn parse_port(raw_port: &str, full_url: &str) -> Result<u16, S2Error> {
    let port = raw_port.parse::<u16>().map_err(|_| {
        S2Error::Adapter(format!(
            "invalid port `{raw_port}` in peer URL `{full_url}`"
        ))
    })?;
    if port == 0 {
        return Err(S2Error::Adapter(format!(
            "port cannot be 0 in peer URL `{full_url}`"
        )));
    }
    Ok(port)
}

fn strip_prefix_ignore_ascii_case<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    if input.len() >= prefix.len() && input[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&input[prefix.len()..])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use s2_engine::S2Response;
    use s2_spec::{CardHealth, CardMode, MachineCard};
    use std::net::TcpListener;
    use std::thread;

    fn sample_card() -> MachineCard {
        MachineCard {
            id: "test-peer-01".to_owned(),
            address: "127.0.0.1".to_owned(),
            port: 7722,
            os: "windows".to_owned(),
            distro: "Windows 11 Pro".to_owned(),
            arch: "x86_64".to_owned(),
            init: "scm".to_owned(),
            mode: CardMode::Ro,
            cpu_brand: "AMD Ryzen 9 7950X".to_owned(),
            cpu_cores: 16,
            cpu_threads: 32,
            dram_mb: 65_536,
            gpu: "NVIDIA GeForce RTX 4090".to_owned(),
            vram_mb: 24_576,
            storage_gb: 2000,
            storage_buses: vec!["nvme".into()],
            caps: vec!["dxgi_vram".into(), "win32_scm".into()],
            health: CardHealth::Ok,
            anomalies: 0,
            coverage: s2_spec::CoverageState::Available,
            trust: s2_spec::CardTrust::Ambient,
            https_url: String::new(),
        }
    }

    fn spawn_single_response_server(raw_http_response: Vec<u8>) -> (u16, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let port = listener.local_addr().expect("local addr").port();

        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept client");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("set timeout");

            let mut req_buf = Vec::new();
            let mut tmp = [0_u8; 1024];
            let mut expected_total = None;
            loop {
                match stream.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => {
                        req_buf.extend_from_slice(&tmp[..n]);
                        if expected_total.is_none()
                            && let Some(body_start) = find_header_end(&req_buf)
                        {
                            let header_str = String::from_utf8_lossy(&req_buf[..body_start]);
                            let cl = header_str
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            expected_total = Some(body_start + cl);
                        }
                        if let Some(total) = expected_total
                            && req_buf.len() >= total
                        {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }

            stream
                .write_all(&raw_http_response)
                .expect("write mock response");
            let _ = stream.flush();
            String::from_utf8_lossy(&req_buf).into_owned()
        });

        (port, handle)
    }

    #[test]
    fn parse_peer_url_supports_variants() {
        assert_eq!(
            parse_peer_url("http://test-01.local:7722").unwrap(),
            ParsedPeerUrl {
                host: "test-01.local".to_owned(),
                port: 7722,
                base_path: String::new(),
            }
        );
        assert_eq!(
            parse_peer_url("192.168.1.50:7722").unwrap(),
            ParsedPeerUrl {
                host: "192.168.1.50".to_owned(),
                port: 7722,
                base_path: String::new(),
            }
        );
        assert_eq!(
            parse_peer_url("http://[::1]:7722/").unwrap(),
            ParsedPeerUrl {
                host: "::1".to_owned(),
                port: 7722,
                base_path: String::new(),
            }
        );
        assert!(parse_peer_url("https://peer:7722").is_err());
        assert!(parse_peer_url("").is_err());
    }

    #[test]
    fn http_get_card_with_content_length() {
        let card = sample_card();
        let body = serde_json::to_vec(&S2Response::Card(card.clone())).unwrap();
        let mut resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        resp.extend_from_slice(&body);

        let (port, handle) = spawn_single_response_server(resp);
        let parsed: S2Response = http_get_json(
            "127.0.0.1",
            port,
            "/api/v1/s2?c=card",
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .expect("GET /api/v1/s2?c=card should succeed");

        let received_req = handle.join().expect("server thread");
        assert!(received_req.starts_with("GET /api/v1/s2?c=card HTTP/1.1\r\n"));
        assert_eq!(parsed, S2Response::Card(card));
    }

    #[test]
    fn http_post_exec_with_chunked_encoding() {
        let expected = S2Response::ScalarCount {
            domain: "services".to_owned(),
            count: 42,
        };
        let json = serde_json::to_vec(&expected).unwrap();
        let split = json.len() / 2;
        let c1 = &json[..split];
        let c2 = &json[split..];

        let mut resp = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
        resp.extend_from_slice(format!("{:x}\r\n", c1.len()).as_bytes());
        resp.extend_from_slice(c1);
        resp.extend_from_slice(b"\r\n");
        resp.extend_from_slice(format!("{:x}\r\n", c2.len()).as_bytes());
        resp.extend_from_slice(c2);
        resp.extend_from_slice(b"\r\n0\r\n\r\n");

        let (port, handle) = spawn_single_response_server(resp);

        #[derive(Serialize)]
        struct ExecBody<'a> {
            cmd: &'a str,
        }

        let got: S2Response = http_post_json(
            "127.0.0.1",
            port,
            "/api/v1/s2",
            &ExecBody {
                cmd: "this services count",
            },
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .expect("POST /api/v1/s2 chunked response should succeed");

        let received_req = handle.join().expect("server thread");
        assert!(received_req.starts_with("POST /api/v1/s2 HTTP/1.1\r\n"));
        assert!(received_req.contains("\"cmd\":\"this services count\""));
        assert_eq!(got, expected);
    }

    #[test]
    fn http_error_statuses_propagate_cleanly() {
        let body_403 = br#"{"error":"mutations disabled in read-only mode"}"#;
        let mut resp_403 = format!(
            "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body_403.len()
        )
        .into_bytes();
        resp_403.extend_from_slice(body_403);

        let (port_403, h403) = spawn_single_response_server(resp_403);
        let err_403 = http_get_json::<S2Response>(
            "127.0.0.1",
            port_403,
            "/api/v1/s2?c=card",
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .expect_err("403 must return error");
        let _ = h403.join();
        let msg_403 = err_403.to_string();
        assert!(msg_403.contains("HTTP 403"), "got: {msg_403}");
        assert!(
            msg_403.contains("mutations disabled in read-only mode"),
            "got: {msg_403}"
        );

        let body_500 = b"internal adapter panic";
        let mut resp_500 = format!(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body_500.len()
        )
        .into_bytes();
        resp_500.extend_from_slice(body_500);

        let (port_500, h500) = spawn_single_response_server(resp_500);
        let err_500 = http_get_json::<S2Response>(
            "127.0.0.1",
            port_500,
            "/api/v1/s2?c=card",
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .expect_err("500 must return error");
        let _ = h500.join();
        let msg_500 = err_500.to_string();
        assert!(msg_500.contains("HTTP 500"), "got: {msg_500}");
        assert!(msg_500.contains("internal adapter panic"), "got: {msg_500}");
    }

    #[test]
    fn http_put_json_and_delete_work_cleanly() {
        #[derive(Serialize)]
        struct RouteReq<'a> {
            prefix: &'a str,
            upstream: &'a str,
        }

        let put_body = br#"{"ok":true,"url":"https://s2.node-zero.internal"}"#;
        let mut put_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            put_body.len()
        )
        .into_bytes();
        put_resp.extend_from_slice(put_body);

        let (put_port, put_handle) = spawn_single_response_server(put_resp);
        let parsed: Value = http_put_json(
            "127.0.0.1",
            put_port,
            "/v1/routes",
            &RouteReq {
                prefix: "s2",
                upstream: "127.0.0.1:7722",
            },
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .expect("PUT /v1/routes should succeed");
        let received_put = put_handle.join().expect("put server thread");
        assert!(received_put.starts_with("PUT /v1/routes HTTP/1.1\r\n"));
        assert!(received_put.contains("\"prefix\":\"s2\""));
        assert_eq!(
            parsed.get("url").and_then(Value::as_str),
            Some("https://s2.node-zero.internal")
        );

        let del_resp = b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_vec();
        let (del_port, del_handle) = spawn_single_response_server(del_resp);
        let del_out = http_delete(
            "127.0.0.1",
            del_port,
            "/v1/routes/s2",
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .expect("DELETE /v1/routes/s2 should succeed");
        let received_del = del_handle.join().expect("delete server thread");
        assert!(received_del.starts_with("DELETE /v1/routes/s2 HTTP/1.1\r\n"));
        assert_eq!(del_out.status, 204);
    }

    #[test]
    fn http_get_bytes_returns_pem_and_propagates_errors() {
        let pem = b"-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
        let mut resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-x509-ca-cert\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            pem.len()
        )
        .into_bytes();
        resp.extend_from_slice(pem);

        let (port, handle) = spawn_single_response_server(resp);
        let bytes = http_get_bytes(
            "127.0.0.1",
            port,
            "/v1/certmesh/web-root",
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .expect("GET web-root bytes should succeed");
        let req = handle.join().expect("pem server thread");
        assert!(req.starts_with("GET /v1/certmesh/web-root HTTP/1.1\r\n"));
        assert_eq!(bytes, pem);

        let err_body = br#"{"error":"no Certmesh web root is active"}"#;
        let mut err_resp = format!(
            "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            err_body.len()
        )
        .into_bytes();
        err_resp.extend_from_slice(err_body);

        let (err_port, err_handle) = spawn_single_response_server(err_resp);
        let err = http_get_bytes(
            "127.0.0.1",
            err_port,
            "/v1/certmesh/web-root",
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .expect_err("503 should fail");
        let _ = err_handle.join();
        assert!(err.to_string().contains("HTTP 503"));
        assert!(err.to_string().contains("no Certmesh web root is active"));
    }
}
