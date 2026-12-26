//! One registration worker per ordinary S² server. Koi's lifecycle stream
//! wakes it on restart without polling the host or keeping media active.
use s2_engine::{S2Engine, assemble_machine_card};
use s2_fleet::{KoiBridge, KoiRegistrar, http_client};
use s2_spec::CardMode;
use std::{io, sync::Arc, time::Duration};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};

const HEALTH: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(30);

pub(super) fn start(
    engine: Arc<S2Engine>,
    mode: CardMode,
    port: u16,
    proxy_port: u16,
) -> Option<(oneshot::Sender<()>, tokio::task::JoinHandle<()>)> {
    let bridge = KoiBridge::from_env();
    let endpoint = http_client::parse_peer_url(bridge.url()?).ok()?;
    let registrar = KoiRegistrar::pending(bridge, port, proxy_port)?;
    let (stop, rx) = oneshot::channel();
    let worker = tokio::spawn(run(engine, mode, port, registrar, endpoint, rx));
    Some((stop, worker))
}

async fn run(
    engine: Arc<S2Engine>,
    mode: CardMode,
    port: u16,
    mut registrar: KoiRegistrar,
    endpoint: http_client::ParsedPeerUrl,
    mut stop: oneshot::Receiver<()>,
) {
    let mut delay = RETRY;
    'connect: loop {
        let connected = tokio::select! {
            biased;
            _ = &mut stop => break,
            result = timeout(Duration::from_secs(4), connect(&endpoint)) => result,
        };
        if let Ok(Ok(session)) = connected {
            let mut instance = session.as_ref().map(|(id, _)| id.clone());
            let mut retry_local = false;
            let lost = wait_for_stop(session);
            tokio::pin!(lost);
            loop {
                // A single owner serializes offer replacement, health, and
                // shutdown. No detached retry can republish after cleanup.
                let source = Arc::clone(&engine);
                let ready = instance.take();
                let work = tokio::task::spawn_blocking(move || {
                    let result =
                        assemble_machine_card(source.adapter().as_ref(), mode, port.into())
                            .and_then(|card| registrar.refresh(&card, ready.as_deref()));
                    (registrar, result)
                });
                let Ok((reg, result)) = work.await else {
                    return;
                };
                registrar = reg;
                match result {
                    Ok(true) => eprintln!(
                        "s2 koi published web and MCP offers ({})",
                        registrar.s2_https_url().unwrap_or("local only")
                    ),
                    Ok(false) => {}
                    Err(_) => {
                        if delay == RETRY {
                            eprintln!("s2 koi registration or readiness unavailable, retrying");
                        }
                        break;
                    }
                }
                delay = RETRY;
                // Koi can accept session offers before HTTPS has converged.
                // Recheck a newly local-only publication once, then go idle.
                let next = if matches!(result, Ok(true))
                    && registrar.s2_https_url().is_none()
                    && !retry_local
                {
                    retry_local = true;
                    Duration::from_secs(5)
                } else {
                    HEALTH
                };
                tokio::select! {
                    biased;
                    _ = &mut stop => break 'connect,
                    _ = &mut lost => break,
                    _ = sleep(next) => {},
                }
            }
        }
        tokio::select! {
            _ = &mut stop => break,
            _ = sleep(delay) => delay = (delay * 2).min(MAX_RETRY),
        }
    }
    let _ = tokio::task::spawn_blocking(move || registrar.shutdown()).await;
}

type Session = Option<(String, BufReader<TcpStream>)>;

async fn connect(endpoint: &http_client::ParsedPeerUrl) -> io::Result<Session> {
    let http_client::ParsedPeerUrl {
        host,
        port,
        base_path,
    } = endpoint;
    if host
        .chars()
        .chain(base_path.chars())
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut socket = TcpStream::connect((host.as_str(), *port)).await?;
    let authority = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    // Request a close-delimited HTTP/1.0 body. No HTTP chunk framing is
    // allowed to become part of the SSE data.
    socket.write_all(format!(
        "GET {base_path}/v1/lifecycle HTTP/1.0\r\nHost: {authority}:{port}\r\nAccept: text/event-stream\r\n\r\n"
    ).as_bytes()).await?;
    let mut input = BufReader::new(socket);
    Ok(ready(&mut input).await?.map(|id| (id, input)))
}

async fn line(input: &mut (impl AsyncBufRead + Unpin)) -> io::Result<String> {
    let mut buf = String::new();
    (&mut *input).take(4096).read_line(&mut buf).await?;
    if !buf.ends_with('\n') {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(buf.trim_end().to_owned())
}

async fn ready(input: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Option<String>> {
    let status = line(input).await?;
    match status.split_whitespace().nth(1) {
        Some("200") => {}
        // A daemon without the stream still gets instance checks at heartbeat.
        Some("404") => return Ok(None),
        _ => return Err(io::ErrorKind::InvalidData.into()),
    }
    let mut sse = false;
    loop {
        let header = line(input).await?;
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("transfer-encoding") {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if name.eq_ignore_ascii_case("content-type") {
                sse = value
                    .split(';')
                    .next()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/event-stream"));
            }
        }
    }
    if !sse {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[derive(serde::Deserialize)]
    struct Event {
        state: String,
        instance_id: String,
    }
    loop {
        let field = line(input).await?;
        if let Some(data) = field.strip_prefix("data:") {
            let event: Event = serde_json::from_str(data)?;
            if event.state != "ready" || event.instance_id.trim().is_empty() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(Some(event.instance_id));
        }
    }
}

async fn wait_for_stop(session: Session) {
    let Some((_, mut input)) = session else {
        return std::future::pending().await;
    };
    // Koi sends keepalive comments and at most one further event (stopping).
    // Reconnect on that transition, a silent connection, EOF or malformed data.
    while let Ok(Ok(field)) = timeout(Duration::from_secs(45), line(&mut input)).await {
        if !field.is_empty() && !field.starts_with(':') {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use tokio::net::TcpListener;

    const SSE: &str = "HTTP/1.0 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";

    #[tokio::test]
    async fn only_ready_starts_a_session() {
        let mut missing = b"HTTP/1.0 404 Not Found\r\n\r\n".as_slice();
        assert!(ready(&mut missing).await.unwrap().is_none());
        for event in [
            r#"{"state":"stopping","instance_id":"abc"}"#,
            r#"{"state":"ready","instance_id":""}"#,
            r#"{"state":"unknown","instance_id":"abc"}"#,
            "not-json",
        ] {
            let msg = format!("{SSE}event: lifecycle\ndata: {event}\n\n");
            assert!(ready(&mut msg.as_bytes()).await.is_err());
        }
        let long = format!("{SSE}{}\n", "a".repeat(4097));
        assert!(ready(&mut long.as_bytes()).await.is_err());
        let chunked = SSE.replace("200 OK", "200 OK\r\nTransfer-Encoding: chunked");
        assert!(ready(&mut chunked.as_bytes()).await.is_err());
    }

    #[tokio::test]
    async fn lifecycle_eof_restores_offers_before_heartbeat_and_stops_cleanly() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let endpoint = http_client::parse_peer_url(&url).unwrap();
        let registrar = KoiRegistrar::pending(KoiBridge::new(Some(url)), 7722, 17722).unwrap();
        let engine = Arc::new(S2Engine::new(Arc::new(s2_engine::FixtureAdapter)));
        let (tx, rx) = oneshot::channel();
        let mut stop = Some(tx);
        let task = tokio::spawn(run(engine, CardMode::Ro, 7722, registrar, endpoint, rx));
        let mut events = None;
        let mut epoch = 0;
        let mut counts = [0; 3];
        let mut route_writes = 0;
        timeout(Duration::from_secs(12),async {
            loop {
                let (socket,_) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(socket);
                let request = line(&mut reader).await.unwrap();
                let mut length = 0;
                loop {
                    let header = line(&mut reader).await.unwrap();
                    if header.is_empty() {break;}
                    if let Some(v) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse::<usize>().unwrap();
                    }
                }
                let mut buf = vec![0; length];
                reader.read_exact(&mut buf).await.unwrap();
                let mut socket = reader.into_inner();
                let mut terminate = false;
                let mut doctor = false;
                let body = match request.split_whitespace().nth(1).unwrap() {
                    "/v1/lifecycle" => {
                        epoch += 1;
                        assert!(epoch <= 2);
                        let data=json!({"state":"ready","instance_id":epoch.to_string()});
                        socket.write_all(format!("{SSE}event: lifecycle\ndata: {data}\n\n: keepalive\n\n").as_bytes()).await.unwrap();
                        events=Some(socket);
                        continue;
                    }
                    "/v1/status" => json!({"instance_id":epoch.to_string()}),
                    "/v1/certmesh/https-info" => json!({"active":false}),
                    "/v1/routes" => {route_writes+=1;json!({})}
                    "/v1/offers" => {
                        let req:Value=serde_json::from_slice(&buf).unwrap();
                        let offers=req["offers"].as_array().unwrap();
                        if offers.is_empty() {
                            assert!(stop.is_none());
                            terminate=true;
                        } else {
                            assert_eq!(offers.len(),2);
                            assert_eq!(offers[0]["port"],17722);
                            assert_eq!(offers[1]["port"],17722);
                            counts[epoch]+=1;
                        }
                        json!({})
                    }
                    "/v1/evidence/readiness" => {
                        assert_eq!(counts[epoch],1);
                        let req:Value=serde_json::from_slice(&buf).unwrap();
                        doctor=req["observer"]=="s2.doctor";
                        json!({})
                    }
                    "/v1/routes/s2" => json!({}),
                    other=>panic!("unexpected path {other}"),
                }.to_string();
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
                if terminate {break;}
                if doctor {
                    if epoch==1 {
                        // A crash gives no stopping frame.
                        drop(events.take().unwrap());
                    } else {
                        stop.take().unwrap().send(()).unwrap();
                    }
                }
            }
            task.await.unwrap();
        }).await.unwrap();
        assert_eq!(counts, [0, 1, 1]);
        assert_eq!(route_writes, 1);
    }
}
