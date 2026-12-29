use super::*;
use crate::card::*;
use mdns_sd::ServiceInfo;
use s2_engine::{FleetProvider, S2Error, S2Response};
use s2_spec::{CardTrust, FleetFailureKind, MachineCard, ResourcePath, ResourceWireQuery};
use std::sync::{Arc, Mutex, atomic::Ordering};
use std::time::Duration;
mod security;
mod wire;
use s2_spec::{CardHealth, CardMode};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

fn sample_card(id: &str, anomalies: u64) -> MachineCard {
    MachineCard {
        id: id.to_owned(),
        address: "0.0.0.0".to_owned(),
        port: 0,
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
        storage_gb: 2048,
        storage_buses: vec!["nvme".into()],
        caps: vec!["dxgi_vram".into(), "win32_scm".into()],
        health: if anomalies == 0 {
            CardHealth::Ok
        } else {
            CardHealth::Attention
        },
        anomalies,
        coverage: s2_spec::CoverageState::Available,
        trust: s2_spec::CardTrust::Ambient,
        https_url: String::new(),
    }
}

fn read_http_request(stream: &mut std::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut scratch = [0_u8; 1024];
    let mut expected_total = None;
    loop {
        match stream.read(&mut scratch) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&scratch[..n]);
                if expected_total.is_none()
                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let body_start = pos + 4;
                    let headers = String::from_utf8_lossy(&buf[..body_start]);
                    let content_len = headers
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    expected_total = Some(body_start + content_len);
                }
                if let Some(total) = expected_total
                    && buf.len() >= total
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

#[test]
fn fleet_provider_discovers_static_peer_and_executes_remote_cmd() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock peer");
    let port = listener.local_addr().expect("peer addr").port();
    let mock_card = sample_card("mock-peer-alpha", 0);
    let card_for_server = mock_card.clone();

    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept request");
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let req = read_http_request(&mut stream);

            let (status_line, body_bytes) = if req.starts_with("GET /api/v1/s2?c=card ") {
                (
                    "HTTP/1.1 200 OK",
                    serde_json::to_vec(&S2Response::Card(card_for_server.clone())).unwrap(),
                )
            } else if req.starts_with("POST /api/v1/s2 ") {
                assert!(
                    req.contains("\"cmd\":\"this system.compute.memory.inventory count\""),
                    "unexpected exec payload: {req}"
                );
                (
                    "HTTP/1.1 200 OK",
                    serde_json::to_vec(&S2Response::ScalarCount {
                        domain: "memory".to_owned(),
                        count: 3,
                    })
                    .unwrap(),
                )
            } else {
                (
                    "HTTP/1.1 404 Not Found",
                    br#"{"error":"unknown endpoint"}"#.to_vec(),
                )
            };

            let mut raw = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body_bytes.len()
            )
            .into_bytes();
            raw.extend_from_slice(&body_bytes);
            stream.write_all(&raw).expect("write mock response");
            let _ = stream.flush();
        }
    });

    let mock_url = format!("http://127.0.0.1:{port}");
    let provider = MdnsFleetProvider::with_config(Duration::from_millis(50), vec![mock_url])
        .with_koi_url(None);

    let cards = provider
        .discover_cards()
        .expect("discover_cards should succeed");
    let peer = cards
        .iter()
        .find(|c| c.id == "mock-peer-alpha")
        .expect("static mock peer card must be discovered");
    assert_eq!(peer.address, "127.0.0.1");
    assert_eq!(peer.port, u64::from(port));
    assert_eq!(peer.vram_mb, 24_576);

    let exec_resp = provider
        .remote_exec(peer, "this system.compute.memory.inventory count")
        .expect("remote_exec should succeed");
    assert_eq!(
        exec_resp,
        S2Response::ScalarCount {
            domain: "memory".to_owned(),
            count: 3,
        }
    );

    server.join().expect("mock peer thread");
}

#[test]
fn mdns_advertiser_start_update_shutdown_lifecycle() {
    let initial_card = sample_card("s2-unit-test-host", 0);
    match MdnsAdvertiser::start(&initial_card, 17722) {
        Ok(mut adv) => {
            assert_eq!(adv.port(), 17722);
            assert_eq!(
                adv.fullname(),
                format!("s2-unit-test-host.{S2_MDNS_SERVICE_TYPE}")
            );

            let updated_card = sample_card("s2-unit-test-host", 2);
            adv.update(&updated_card)
                .expect("updating advertised TXT properties should succeed");

            adv.shutdown();
        }
        Err(err) => {
            // In restricted CI/sandbox environments without UDP multicast support,
            // tolerate bind errors gracefully while ensuring error is structured.
            assert!(!err.to_string().is_empty());
        }
    }
}

#[test]
fn extract_instance_id_strips_service_suffix() {
    assert_eq!(
        extract_instance_id("node-zero._s2._tcp.local.", S2_MDNS_SERVICE_TYPE),
        "node-zero"
    );
    assert_eq!(
        extract_instance_id("GPU-Rig-01._S2._TCP.LOCAL.", S2_MDNS_SERVICE_TYPE),
        "GPU-Rig-01"
    );
}

#[test]
fn drop_unusable_destinations_without_aliasing_instance_names() {
    for addr in [
        "fe80::1",
        "169.254.3.9",
        "0.0.0.0",
        "ff02::fb",
        "127.0.0.1",
        "::ffff:169.254.1.2",
    ] {
        let info = ServiceInfo::new(
            S2_MDNS_SERVICE_TYPE,
            "desk (2)",
            "desk-2.local.",
            addr,
            7722,
            None,
        )
        .unwrap();
        assert!(service_info_to_card(&info).is_none());
    }
    assert_eq!(
        extract_instance_id("desk (2)._s2._tcp.local.", S2_MDNS_SERVICE_TYPE),
        "desk (2)"
    );
}

#[test]
fn ipv6_only_service_info_uses_txt_ip4_hint() {
    let mut props: std::collections::HashMap<String, String> = sample_card("bsd-box", 0)
        .to_mdns_txt()
        .into_iter()
        .collect();
    props.insert("ip4".to_owned(), "192.0.2.42".to_owned());

    let info = ServiceInfo::new(
        S2_MDNS_SERVICE_TYPE,
        "bsd-box",
        "bsd-box.local.",
        "fd1c:be13:d3b9:651c::1",
        7722,
        props,
    )
    .expect("ipv6 service info");

    let card = service_info_to_card(&info).expect("resolved card");
    assert_eq!(card.id, "bsd-box");
    assert_eq!(card.address, "192.0.2.42");
    assert_eq!(card.port, 7722);
}

struct CountingHttpServer {
    port: u16,
    hits: Arc<std::sync::atomic::AtomicUsize>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl CountingHttpServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&str) -> (u16, Vec<u8>) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind counting server");
        let port = listener.local_addr().expect("counting addr").port();
        listener
            .set_nonblocking(true)
            .expect("nonblocking counting listener");

        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hits_c = Arc::clone(&hits);
        let stop_c = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_c.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let req = read_http_request(&mut stream);
                        if req.is_empty() {
                            continue;
                        }
                        hits_c.fetch_add(1, Ordering::AcqRel);
                        let (status, body) = handler(&req);
                        let reason = match status {
                            200 => "OK",
                            404 => "Not Found",
                            _ => "Error",
                        };
                        let mut raw = format!(
                            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes();
                        raw.extend_from_slice(&body);
                        let _ = stream.write_all(&raw);
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            port,
            hits,
            stop,
            handle: Some(handle),
        }
    }

    fn hit_count(&self) -> usize {
        self.hits.load(Ordering::Acquire)
    }
}

impl Drop for CountingHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct RecordingVerifiedTransport {
    limits: Mutex<Vec<(Duration, Duration)>>,
    calls: Mutex<Vec<(String, String)>>,
    fail_with: Option<String>,
}

impl RecordingVerifiedTransport {
    fn succeeding() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            limits: Mutex::default(),
            fail_with: None,
        }
    }

    fn failing(msg: &str) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            limits: Mutex::default(),
            fail_with: Some(msg.to_owned()),
        }
    }

    fn recorded_calls(&self) -> Vec<(String, String)> {
        self.calls.lock().expect("lock calls").clone()
    }
}

impl VerifiedHttpsTransport for RecordingVerifiedTransport {
    fn post_exec_verified(
        &self,
        https_url: &str,
        cmd: &str,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> Result<S2Response, S2Error> {
        self.limits
            .lock()
            .unwrap()
            .push((connect_timeout, read_timeout));
        self.calls
            .lock()
            .expect("lock calls")
            .push((https_url.to_owned(), cmd.to_owned()));
        if let Some(ref err) = self.fail_with {
            return Err(S2Error::Adapter(err.clone()));
        }
        Ok(S2Response::ScalarCount {
            domain: "verified_https".to_owned(),
            count: 1,
        })
    }
}
