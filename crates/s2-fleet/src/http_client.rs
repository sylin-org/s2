use s2_engine::S2Error;
use s2_spec::FleetFailureKind;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io::ErrorKind;
use std::time::Duration;

const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;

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

    let (rest, default_port) = if let Some(after_scheme) =
        strip_prefix_ignore_ascii_case(trimmed, "http://")
    {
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
        RequestTimeouts {
            connect_timeout,
            read_timeout,
        },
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
        RequestTimeouts {
            connect_timeout,
            read_timeout,
        },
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
        RequestTimeouts {
            connect_timeout,
            read_timeout,
        },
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
        RequestTimeouts {
            connect_timeout,
            read_timeout,
        },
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
        RequestTimeouts {
            connect_timeout,
            read_timeout,
        },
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
        RequestTimeouts {
            connect_timeout,
            read_timeout,
        },
    )?;
    decode_json_response_classified(host, port, resp)
}

pub(crate) fn classify_io_error(err: &std::io::Error) -> FleetFailureKind {
    match err.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => FleetFailureKind::Timeout,
        ErrorKind::InvalidData => FleetFailureKind::InvalidResponse,
        ErrorKind::ConnectionRefused
        | ErrorKind::HostUnreachable
        | ErrorKind::NetworkUnreachable
        | ErrorKind::AddrNotAvailable => FleetFailureKind::Unreachable,
        _ => FleetFailureKind::TransportError,
    }
}

pub(crate) fn classify_http_error(status: u16, body: &[u8]) -> (FleetFailureKind, String) {
    let detail = extract_error_detail(body);
    let body_kind = serde_json::from_slice::<Value>(body).ok().and_then(|v| {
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

#[derive(Clone, Copy)]
pub(crate) struct RequestTimeouts {
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
}

fn send_http_request(
    method: &str,
    host: &str,
    port: u16,
    path: &str,
    body: Option<&[u8]>,
    accept: &str,
    timeouts: RequestTimeouts,
) -> Result<HttpResponse, S2Error> {
    send_http_request_classified(method, host, port, path, body, accept, timeouts)
        .map_err(|(_, msg)| S2Error::Adapter(msg))
}

fn send_http_request_classified(
    method: &str,
    host: &str,
    port: u16,
    path: &str,
    body: Option<&[u8]>,
    accept: &str,
    timeouts: RequestTimeouts,
) -> Result<HttpResponse, (FleetFailureKind, String)> {
    // A synchronous fleet call can originate inside a single-threaded executor.
    let run = || -> std::io::Result<HttpResponse> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let result = rt.block_on(async {
            let name = host.trim().trim_matches(['[', ']']);
            let stream = tokio::time::timeout(
                timeouts.connect_timeout,
                tokio::net::TcpStream::connect((name, port)),
            )
            .await?
            .map_err(|e| match e.kind() {
                ErrorKind::TimedOut | ErrorKind::WouldBlock => e,
                _ => std::io::Error::new(ErrorKind::HostUnreachable, e),
            })?;
            let request =
                make_request(method, &format_host_header(host, port), path, body, accept)?;
            exchange(stream, request, timeouts.read_timeout).await
        });
        // A blocking resolver may still be finishing after the connect deadline.
        rt.shutdown_background();
        result
    };
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .spawn_scoped(scope, run)?
            .join()
            .map_err(|_| std::io::Error::other("HTTP worker failed"))?
    })
    .map_err(|e| {
        (
            classify_io_error(&e),
            format!("HTTP request to {host}:{port} failed: {e}"),
        )
    })
}

type Request = hyper::Request<http_body_util::Full<hyper::body::Bytes>>;

pub(crate) fn make_request(
    method: &str,
    host: &str,
    path: &str,
    body: Option<&[u8]>,
    accept: &str,
) -> std::io::Result<Request> {
    let mut builder = hyper::Request::builder()
        .method(method)
        .uri(format!("/{}", path.strip_prefix('/').unwrap_or(path)))
        .header("Host", host)
        .header("Accept", accept)
        .header("Connection", "close");
    if body.is_some() {
        builder = builder.header("Content-Type", "application/json");
    }
    builder
        .body(http_body_util::Full::new(
            hyper::body::Bytes::copy_from_slice(body.unwrap_or_default()),
        ))
        .map_err(std::io::Error::other)
}

fn protocol_error(error: hyper::Error) -> std::io::Error {
    use std::error::Error;
    let kind = if error.is_parse() {
        ErrorKind::InvalidData
    } else if error.is_timeout() {
        ErrorKind::TimedOut
    } else if let Some(e) = error
        .source()
        .and_then(|e| e.downcast_ref::<std::io::Error>())
    {
        e.kind()
    } else {
        ErrorKind::Other
    };
    std::io::Error::new(kind, error)
}

/// One bounded HTTP/1 exchange over either TCP or a verified member stream.
pub(crate) async fn exchange(
    stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    request: Request,
    timeout: Duration,
) -> std::io::Result<HttpResponse> {
    use http_body_util::BodyExt;
    use hyper::body::Body;
    tokio::time::timeout(timeout, async {
        let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
            .max_buf_size(MAX_HEADER_BYTES)
            .handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .map_err(protocol_error)?;
        tokio::spawn(connection);
        let response = sender.send_request(request).await.map_err(protocol_error)?;
        let status = response.status().as_u16();
        let mut incoming = response.into_body();
        let oversized =
            || std::io::Error::new(ErrorKind::InvalidData, "HTTP response exceeds 16 MiB");
        if incoming.size_hint().lower() > MAX_RESPONSE_BYTES as u64 {
            return Err(oversized());
        }
        let mut body = Vec::new();
        while let Some(frame) = incoming.frame().await {
            if let Ok(data) = frame.map_err(protocol_error)?.into_data() {
                if data.len() > MAX_RESPONSE_BYTES - body.len() {
                    return Err(oversized());
                }
                body.extend_from_slice(&data);
            }
        }
        Ok(HttpResponse { status, body })
    })
    .await
    .map_err(|_| {
        std::io::Error::new(
            ErrorKind::TimedOut,
            format!("HTTP exchange timed out after {} ms", timeout.as_millis()),
        )
    })?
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
    use std::io::{Read, Write};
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

    fn spawn_single_response_server(
        raw_http_response: Vec<u8>,
    ) -> (u16, thread::JoinHandle<String>) {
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
                            && let Some(body_start) = req_buf
                                .windows(4)
                                .position(|w| w == b"\r\n\r\n")
                                .map(|i| i + 4)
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
                cmd: "this system.service.inventory count",
            },
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .expect("POST /api/v1/s2 chunked response should succeed");

        let received_req = handle.join().expect("server thread");
        assert!(received_req.starts_with("POST /api/v1/s2 HTTP/1.1\r\n"));
        assert!(received_req.contains("\"cmd\":\"this system.service.inventory count\""));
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

    #[tokio::test]
    async fn rejects_oversize_or_malformed_replies_within_a_runtime() {
        for reply in [
            "HTTP/1.1 200 OK\r\nContent-Length: 16777217\r\n\r\n",
            "not-http\r\n\r\n",
        ] {
            let (port, worker) = spawn_single_response_server(reply.as_bytes().to_vec());
            let limit = Duration::from_secs(2);
            let (kind, _) = send_http_request_classified(
                "GET",
                "127.0.0.1",
                port,
                "/",
                None,
                "*/*",
                RequestTimeouts {
                    connect_timeout: limit,
                    read_timeout: limit,
                },
            )
            .unwrap_err();
            assert_eq!(kind, FleetFailureKind::InvalidResponse);
            worker.join().unwrap();
        }
    }
}
