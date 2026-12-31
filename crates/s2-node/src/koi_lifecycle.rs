//! One registration worker per ordinary S² server. Koi's lifecycle stream
//! wakes it on restart without polling the host or keeping media active.
use futures_util::{
    Stream, StreamExt,
    stream::{self, BoxStream},
};
use koi_wire::{ClientError, DaemonLifecycle, Source, StreamEvent};
use s2_engine::{MachineChange, S2Engine};
use s2_fleet::{KoiBridge, KoiRegistrar};
use s2_spec::CardMode;
use std::{sync::Arc, time::Duration};
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep, sleep_until, timeout};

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
            // Subscribe before taking the authoritative snapshot to close
            // the race between initial publication and a membership change.
            let mut changes = tokio::select! {
                _ = &mut stop => break,
                stream = invalidations(&bridge) => stream,
            };
            let mut health = Instant::now();
            let mut check_projection = None;
            let mut tick = true;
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
                    let result = if tick {
                        // Share concurrent startup acquisition, but never extend a
                        // health lease using a minute-old discovery card.
                        source
                            .machine_card(mode, port.into(), Duration::from_secs(5))
                            .and_then(|card| registrar.refresh(&card, ready.as_deref()))
                    } else {
                        registrar.refresh_projection()
                    };
                    (registrar, result)
                });
                let Ok((reg, result)) = work.await else {
                    return;
                };
                registrar = reg;
                if matches!(result, Ok(true)) {
                    // Re-read local facts and verified membership after the
                    // authoritative projection commits. Never echo a hint.
                    engine.invalidate_machine(MachineChange::Hostname);
                }
                match result {
                    Ok(true) => eprintln!(
                        "s2 koi published web and MCP offers ({})",
                        registrar
                            .s2_https_url()
                            .unwrap_or(if registrar.awaiting_projection() {
                                "HTTPS pending"
                            } else {
                                "local only"
                            })
                    ),
                    Ok(false) => {}
                    Err(_) => {
                        if delay == RETRY {
                            eprintln!(
                                "s2 koi registration or readiness unavailable, retrying. Check koi routes for a conflicting s2 mapping."
                            );
                        }
                        break;
                    }
                }
                delay = RETRY;
                if tick {
                    health = Instant::now() + HEALTH;
                }
                // A mesh PUT can race the HTTPS coordinator. One bounded
                // follow-up per publication, never a periodic probe. Local
                // startup cannot consume a later admission's follow-up.
                if !registrar.awaiting_projection() {
                    check_projection = None;
                } else if matches!(result, Ok(true)) {
                    check_projection = Some(Instant::now() + Duration::from_millis(120));
                }
                tick = tokio::select! {
                    biased;
                    _ = &mut stop => break 'connect,
                    _ = &mut lost => break,
                    _ = sleep_until(health) => true,
                    _ = sleep_until(check_projection.unwrap_or(health)), if check_projection.is_some() => {
                        check_projection = None;
                        false
                    }
                    Some(_) = changes.next() => {
                        // Let the coordinator commit the snapshot that
                        // triggered this notification before reading it.
                        sleep(Duration::from_millis(35)).await;
                        false
                    }
                };
            }
        }
        tokio::select! {
            _ = &mut stop => break,
            _ = sleep(delay) => delay = (delay * 2).min(MAX_RETRY),
        }
    }
    let _ = tokio::task::spawn_blocking(move || registrar.shutdown()).await;
}

/// Koi 2.2 exposes local route names in its CertMesh DNS table. It has
/// no routes query source. Activity covers HTTPS readiness even if the
/// DNS set stays unchanged. Neither stream grants authority to publish.
/// Unsupported/closed streams fall back to lifecycle and scheduled health.
async fn invalidations(bridge: &KoiBridge) -> BoxStream<'static, ()> {
    let Some(client) = bridge.client() else {
        return stream::empty().boxed();
    };
    let Some(mut query) =
        s2_fleet::koi::filtered_rows(Source::DnsRecords, "owner", "certmesh".into())
    else {
        return stream::empty().boxed();
    };
    query.query.select = Some(vec!["fqdn".into()]);
    let limit = Duration::from_secs(1);
    let (dns, activity) = tokio::join!(
        timeout(limit, client.watch(&query)),
        timeout(limit, client.watch_activity())
    );
    let mut events = stream::SelectAll::<BoxStream<'static, ()>>::new();
    if let Ok(Ok(dns)) = dns {
        events.push(
            dns.take_while(|r| std::future::ready(r.is_ok()))
                .map(|_| ())
                .boxed(),
        );
    }
    if let Ok(Ok(activity)) = activity {
        events.push(
            activity
                .take_while(|r| std::future::ready(r.is_ok()))
                .filter_map(|event| async move {
                    match event.ok()? {
                        StreamEvent::Gap { .. } => Some(()),
                        StreamEvent::Item(e) => matches!(
                            e.kind.as_str(),
                            "certmesh.https_ready"
                                | "certmesh.https_changed"
                                | "certmesh.https_rotated"
                                | "certmesh.founded"
                                | "certmesh.removed"
                                | "certmesh.renamed"
                        )
                        .then_some(()),
                    }
                })
                .boxed(),
        );
    }
    events.ready_chunks(32).map(|_| ()).boxed()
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
    async fn older_daemon_without_watches_recovers_on_lifecycle_eof() {
        exercise_worker(false).await;
    }

    #[tokio::test]
    async fn join_project_and_depart_without_restarting_or_waiting_for_health() {
        exercise_worker(true).await;
    }

    async fn exercise_worker(watches: bool) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let bridge = KoiBridge::new(Some(url));
        let registrar = KoiRegistrar::pending(bridge.clone(), 7722, 17722).unwrap();
        let engine = Arc::new(S2Engine::isolated(Arc::new(s2_engine::FixtureAdapter)));
        let (tx, rx) = oneshot::channel();
        let mut stop = Some(tx);
        let mut revisions = engine.machine_revision();
        let task = tokio::spawn(run(engine, CardMode::Ro, 7722, registrar, bridge, rx));
        let mut events = None;
        let mut epoch = 0;
        let mut counts = [0; 3];
        let mut dns = None;
        let mut activity = None;
        let mut subscriptions = 0;
        let mut active = false;
        let mut projected = false;
        let mut transition = Instant::now();
        let url = "https://s2.workstation-01.internal";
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
                    path @ ("/v1/watch" | "/v1/activity") => {
                        subscriptions += 1;
                        if watches {
                            socket.write_all(SSE.as_bytes()).await.unwrap();
                            if path == "/v1/watch" {
                                let query:koi_wire::QueryRequest=serde_json::from_slice(&buf).unwrap();
                                assert_eq!(query.source,Source::DnsRecords);
                                dns=Some(socket);
                            } else {
                                activity=Some(socket);
                            }
                            continue;
                        }
                        socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await.unwrap();
                        continue;
                    }
                    "/v1/status" => json!({"version":"2.1","api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"instance_id":epoch.to_string()}),
                    "/v1/certmesh/https-info" => if projected {
                        json!({"active":true,"routes":[{"prefix":"s2","source":"offer:s2","url":url,"upstream":"127.0.0.1:17722"}]})
                    } else { json!({"active":active}) },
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
                            if watches {
                                let (exposure,project) = match counts[epoch] {
                                    1 | 4 => ("local_only","http://127.0.0.1:17722"),
                                    2 => ("mesh_https",""),
                                    3 => ("mesh_https",url),
                                    _ => panic!("unexpected publication"),
                                };
                                for offer in offers {
                                    assert_eq!(offer["exposure"], exposure);
                                    assert_eq!(offer["lease_ttl_ms"], 90_000);
                                }
                                assert_eq!(offers[0]["project"].as_str().unwrap_or_default(), project);
                                let mcp = if project.is_empty() {String::new()} else {format!("{project}/mcp")};
                                assert_eq!(offers[1]["project"].as_str().unwrap_or_default(),mcp);
                            }
                        }
                        json!({"revision":1})
                    }
                    "/v1/evidence/readiness/batch" => {
                        if !watches {assert_eq!(counts[epoch],1);}
                        let req:Value=serde_json::from_slice(&buf).unwrap();
                        doctor=watches || req[2]["observer"]=="s2.doctor";
                        json!({"revision":1})
                    }
                    other=>panic!("unexpected path {other}"),
                }.to_string();
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
                if terminate {break;}
                if doctor && stop.is_some() {
                    if watches {
                        if counts[epoch]>1 {
                            assert!(revisions.has_changed().unwrap(), "changed projection must wake card publishers");
                        }
                        revisions.borrow_and_update();
                        match counts[epoch] {
                            1 => {
                                // Enrollment after the initial local publication has completed.
                                transition=Instant::now();
                                active=true;
                                let item=json!({"event":"item","data":{"seq":1,"timestamp_ms":1,"kind":"certmesh.https_ready","subject":"","summary":""}});
                                activity.as_mut().unwrap().write_all(format!("event: activity\ndata: {item}\n\n").as_bytes()).await.unwrap();
                            }
                            // No DNS notification for the first projection. This
                            // must be repaired by the per-publication recheck.
                            2 => projected=true,
                            3 => {
                                assert!(transition.elapsed()<Duration::from_secs(3));
                                active=false;
                                projected=false;
                                transition=Instant::now();
                                let answer=json!({"coverage":{"state":"available"},"revision":2,"value":[]});
                                dns.as_mut().unwrap().write_all(format!("event: answer\ndata: {answer}\n\n").as_bytes()).await.unwrap();
                            }
                            4 => {
                                assert!(transition.elapsed()<Duration::from_secs(3));
                                stop.take().unwrap().send(()).unwrap();
                            }
                            _ => unreachable!(),
                        }
                    } else if epoch==1 {
                        // A crash gives no stopping frame.
                        drop(events.take().unwrap());
                    } else {
                        stop.take().unwrap().send(()).unwrap();
                    }
                }
            }
            task.await.unwrap();
        }).await.unwrap();
        assert_eq!(counts, if watches { [0, 4, 0] } else { [0, 1, 1] });
        assert_eq!(subscriptions, 2 * epoch);
    }
}
