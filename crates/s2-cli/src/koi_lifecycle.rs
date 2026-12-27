//! One registration worker per ordinary S² server. Koi's lifecycle stream
//! wakes it on restart without polling the host or keeping media active.
use futures_util::{Stream, StreamExt};
use koi_wire::{ClientError, DaemonLifecycle};
use s2_engine::{S2Engine, assemble_machine_card};
use s2_fleet::{KoiBridge, KoiRegistrar};
use s2_spec::CardMode;
use std::{sync::Arc, time::Duration};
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
    let registrar = KoiRegistrar::pending(bridge.clone(), port, proxy_port)?;
    let (stop, rx) = oneshot::channel();
    let worker = tokio::spawn(run(engine, mode, port, registrar, bridge, rx));
    Some((stop, worker))
}

async fn run(
    engine: Arc<S2Engine>,
    mode: CardMode,
    port: u16,
    mut registrar: KoiRegistrar,
    bridge: KoiBridge,
    mut stop: oneshot::Receiver<()>,
) {
    let mut delay = RETRY;
    'connect: loop {
        let connected = tokio::select! {
            biased;
            _ = &mut stop => break,
            result = timeout(Duration::from_secs(4), session(&bridge)) => result,
        };
        if let Ok(Ok(session)) = connected {
            let mut instance = session.as_ref().map(|(id, _)| id.clone());
            let mut retry_local = false;
            let lost = async move {
                let Some((_, mut stream)) = session else {
                    return std::future::pending::<()>().await;
                };
                // Stopping, a new Ready, lost transport or malformed data all
                // require a fresh connection and a new instance check.
                let _ = stream.next().await;
            };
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

async fn session(
    bridge: &KoiBridge,
) -> Result<
    Option<(
        String,
        impl Stream<Item = Result<DaemonLifecycle, ClientError>> + Unpin + use<>,
    )>,
    (),
> {
    let client = bridge.client().ok_or(())?;
    let mut stream = match client.watch_lifecycle().await {
        Ok(stream) => stream,
        Err(ClientError::Api { status: 404, .. }) => return Ok(None), // 2.0 heartbeat only
        Err(_) => return Err(()),
    };
    match stream.next().await {
        Some(Ok(DaemonLifecycle::Ready { instance_id })) if !instance_id.trim().is_empty() => {
            Ok(Some((instance_id, stream)))
        }
        Some(Ok(DaemonLifecycle::Stopping { .. }))
        | Some(Ok(DaemonLifecycle::Ready { .. }))
        | Some(Err(_))
        | None => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    const SSE: &str =
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

    #[tokio::test]
    async fn only_ready_starts_a_session() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bridge = KoiBridge::new(Some(format!("http://{}", listener.local_addr().unwrap())));
        for (event, expected) in [
            ("404", 0),
            ("403", -1),
            (r#"{"state":"stopping","instance_id":"abc"}"#, -1),
            (r#"{"state":"ready","instance_id":""}"#, -1),
            (r#"{"state":"unknown","instance_id":"abc"}"#, -1),
            ("not-json", -1),
            (r#"{"state":"ready","instance_id":"abc"}"#, 1),
        ] {
            let response = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                while reader.read_line(&mut line).await.unwrap() > 0 && !line.ends_with("\r\n\r\n")
                {
                }
                let msg = if matches!(event, "404" | "403") {
                    format!("HTTP/1.1 {event} Error\r\nContent-Length: 0\r\n\r\n")
                } else {
                    let data = format!("event: lifecycle\ndata: {event}\n\n");
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{data}\r\n0\r\n\r\n",
                        data.len()
                    )
                };
                socket.write_all(msg.as_bytes()).await.unwrap();
            };
            let ((), result) = tokio::join!(response, session(&bridge));
            assert_eq!(
                match result {
                    Err(()) => -1,
                    Ok(None) => 0,
                    Ok(Some((id, _))) => {
                        assert_eq!(id, "abc");
                        1
                    }
                },
                expected
            );
        }
    }

    #[tokio::test]
    async fn lifecycle_eof_restores_offers_before_heartbeat_and_stops_cleanly() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let bridge = KoiBridge::new(Some(url));
        let registrar = KoiRegistrar::pending(bridge.clone(), 7722, 17722).unwrap();
        let engine = Arc::new(S2Engine::isolated(Arc::new(s2_engine::FixtureAdapter)));
        let (tx, rx) = oneshot::channel();
        let mut stop = Some(tx);
        let task = tokio::spawn(run(engine, CardMode::Ro, 7722, registrar, bridge, rx));
        let mut events = None;
        let mut epoch = 0;
        let mut counts = [0; 3];
        let mut route_writes = 0;
        timeout(Duration::from_secs(12),async {
            loop {
                let (socket,_) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(socket);
                let mut request=String::new();
                reader.read_line(&mut request).await.unwrap();
                let mut length = 0;
                loop {
                    let mut header=String::new();
                    reader.read_line(&mut header).await.unwrap();
                    if header.trim().is_empty() {break;}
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
                    "/v1/status" => json!({"version":"2.1","api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"instance_id":epoch.to_string()}),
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
                        json!({"revision":1})
                    }
                    "/v1/evidence/readiness/batch" => {
                        assert_eq!(counts[epoch],1);
                        let req:Value=serde_json::from_slice(&buf).unwrap();
                        doctor=req[2]["observer"]=="s2.doctor";
                        json!({"revision":1})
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
