//! Automatic Koi member handoff. The OS authenticates the local Koi
//! process before the first byte. Certmesh owns remote proof and revocation.
use super::{Ingress, MemberLookup, has_forwarding_headers};
use axum::{
    Router,
    extract::Request,
    http::{StatusCode, header},
    middleware::{Next, from_fn},
    response::IntoResponse,
};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use s2_spec::TrustRing;
use std::{io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

/// Windows standard users cannot register services on Koi's SYSTEM pipe.
/// Admit only typed metrics and workload evidence, single suggestions or diagnostic reads and the discovery card.
#[cfg(windows)]
pub(super) async fn metrics(
    axum::extract::Path((name, pin)): axum::extract::Path<(String, String)>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    if addr.ip() != std::net::Ipv4Addr::LOCALHOST
        || headers.get_all(header::HOST).iter().count() != 1
        || headers[header::HOST] != "127.0.0.1:7722"
        || headers.contains_key(header::ORIGIN)
        || headers.contains_key("sec-fetch-site")
        || !headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v == "application/json")
        || has_forwarding_headers(&headers)
        || !id(&pin)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let data = if body.as_ref() == br#"{"cmd":"card"}"# {
        body.to_vec()
    } else if let Some(query) = s2_fleet::suggestion_read(&body) {
        query
    } else {
        let Ok(query) = serde_json::from_slice::<s2_spec::VersionedWireQuery>(&body) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        if query.domain != "metrics" && !s2_fleet::workload_read(&query) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let Ok(data) = serde_json::to_vec(&query) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        data
    };
    let result = timeout(Duration::from_secs(12), async {
        let (host, pipe) = s2_fleet::open_pinned(name, Some(pin)).await.ok()?;
        let (mut send, connection) = hyper::client::conn::http1::handshake(TokioIo::new(pipe))
            .await
            .ok()?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        let request = axum::http::Request::post("/api/v1/s2")
            .header(header::HOST, host)
            .header(header::CONNECTION, "close")
            .header(header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(data))
            .ok()?;
        let response = send.send_request(request).await.ok()?;
        if response.status().is_redirection() {
            return None;
        }
        let status = response.status();
        let bytes = axum::body::to_bytes(
            axum::body::Body::new(response.into_body()),
            16 * 1024 * 1024,
        )
        .await
        .ok()?;
        let json = serde_json::from_slice::<serde_json::Value>(&bytes).ok()?;
        Some((status, axum::Json(json)).into_response())
    })
    .await;
    result
        .ok()
        .flatten()
        .unwrap_or_else(|| StatusCode::BAD_GATEWAY.into_response())
}

/// A local browser may read a named peer. Never forward client headers,
/// cookies, redirects, arbitrary paths or active HTML from the remote host.
pub(super) async fn relay(
    axum::extract::Path((name, resource)): axum::extract::Path<(String, String)>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    req: Request,
) -> axum::response::Response {
    let h = req.headers();
    if !matches!(resource.as_str(), "s2" | "policy")
        || super::classify_caller_ring(Some(addr.ip()), h) != TrustRing::Local
        || h.get_all(header::HOST).iter().count() != 1
        || h.get_all(header::ORIGIN).iter().count() > 1
        || h.get(header::ORIGIN).is_some_and(|v| {
            v != format!("http://{}", h[header::HOST].to_str().unwrap_or_default()).as_str()
        })
        || h.get("sec-fetch-site")
            .is_some_and(|v| v != "same-origin" && v != "none")
        || req.uri().authority().is_some()
        || req.method() != axum::http::Method::GET
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let query = req.uri().query().unwrap_or("");
    let result = timeout(Duration::from_secs(12), async {
        let (host, pipe) = s2_fleet::open_member(name).await.ok()?;
        let (mut send, connection) = hyper::client::conn::http1::handshake(TokioIo::new(pipe))
            .await
            .ok()?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        let request = axum::http::Request::get(format!("/api/v1/{resource}?{query}"))
            .header(header::HOST, host)
            .header(header::CONNECTION, "close")
            .body(axum::body::Body::empty())
            .ok()?;
        let response = send.send_request(request).await.ok()?;
        if response.status().is_redirection() {
            return None;
        }
        let mime = response
            .headers()
            .get(header::CONTENT_TYPE)?
            .to_str()
            .ok()?;
        if !matches!(
            mime.split(';').next()?.trim(),
            "application/json"
                | "text/event-stream"
                | "multipart/x-mixed-replace"
                | "image/png"
                | "image/jpeg"
                | "video/mp4"
                | "audio/wav"
                | "application/octet-stream"
        ) {
            return None;
        }
        let builder = axum::http::Response::builder()
            .status(response.status())
            .header(header::CONTENT_TYPE, mime)
            .header(header::CACHE_CONTROL, "no-store")
            .header("X-Content-Type-Options", "nosniff")
            .header("Cross-Origin-Resource-Policy", "same-origin")
            .header("Content-Security-Policy", "default-src 'none'; sandbox");
        builder
            .body(axum::body::Body::new(response.into_body()))
            .ok()
    })
    .await;
    result.ok().flatten().unwrap_or_else(|| {
        (StatusCode::BAD_GATEWAY, "Verified Koi member unavailable").into_response()
    })
}

fn id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn validate(line: &str, name: &str, pin: &str) -> bool {
    let Some(line) = line.strip_suffix('\n') else {
        return false;
    };
    let mut fields = line.split(' ');
    matches!((fields.next(),fields.next(),fields.next(),fields.next(),fields.next(),fields.next()),
        (Some("KOI/2"),Some("member"),Some(host),Some(caller),Some(target),None)
        if host == name && caller != target && id(caller) && id(target) && target == pin)
}

fn valid_request(req: &Request, name: &str) -> bool {
    let h = req.headers();
    let mut hosts = h.get_all(header::HOST).iter();
    let mut origins = h.get_all(header::ORIGIN).iter();
    req.uri().authority().is_none()
        && req.version() == axum::http::Version::HTTP_11
        && hosts.next().is_some_and(|v| v == name)
        && hosts.next().is_none()
        && origins
            .next()
            .is_none_or(|v| v == format!("https://{name}").as_str())
        && origins.next().is_none()
        && !has_forwarding_headers(h)
        && !h
            .keys()
            .any(|k| k.as_str().starts_with("x-koi-") || k.as_str().starts_with("x-forwarded-"))
}

async fn serve<S>(mut stream: S, app: Router, lookup: MemberLookup) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let name = timeout(Duration::from_secs(3), async {
        let mut line = Vec::with_capacity(200);
        while line.len() < 400 {
            let byte = stream.read_u8().await?;
            line.push(byte);
            if byte == b'\n' {
                break;
            }
        }
        let line = std::str::from_utf8(&line).map_err(|_| denied())?;
        let (name, pin) = tokio::task::spawn_blocking(move || lookup())
            .await
            .map_err(io::Error::other)?
            .ok_or_else(denied)?;
        if !validate(line, &name, &pin) {
            return Err(denied());
        }
        stream.write_all(format!("READY {line}").as_bytes()).await?;
        Ok::<_, io::Error>(name)
    })
    .await??;
    let app = app
        .layer(axum::Extension(Ingress(TrustRing::Mesh)))
        .layer(from_fn(move |req: Request, next: Next| {
            let valid = valid_request(&req, &name);
            async move {
                if valid {
                    next.run(req).await
                } else {
                    StatusCode::FORBIDDEN.into_response()
                }
            }
        }));
    hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(app))
        .await
        .map_err(io::Error::other)
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::sync::Arc;
    use tokio::net::windows::named_pipe::NamedPipeClient;
    use tokio::sync::Semaphore;

    async fn next() -> io::Result<NamedPipeClient> {
        let mut pipe =
            timeout(Duration::from_secs(3), s2_adapter_windows::koi_pipe::open()).await??;
        timeout(Duration::from_secs(3), pipe.write_all(b"KOI/2 accept s2\n")).await??;
        // No handshake clock runs until Koi assigns an authenticated member.
        pipe.readable().await?;
        Ok(pipe)
    }

    pub(super) async fn listen(app: Router, lookup: MemberLookup) -> io::Result<()> {
        let slots = Arc::new(Semaphore::new(64));
        let mut waiters = tokio::task::JoinSet::new();
        for _ in 0..4 {
            let (slots, app, lookup) = (slots.clone(), app.clone(), lookup.clone());
            waiters.spawn(async move {
                let mut active = tokio::task::JoinSet::new();
                let mut delay = 1;
                loop {
                    let permit = slots.clone().acquire_owned().await.expect("open");
                    let before = tokio::time::Instant::now();
                    if let Ok(pipe) = next().await {
                        let (app, lookup) = (app.clone(), lookup.clone());
                        active.spawn(async move {
                            let _permit = permit;
                            let _ = serve(pipe, app, lookup).await;
                        });
                        while active.try_join_next().is_some() {}
                        delay = 1;
                        if before.elapsed() < Duration::from_millis(10) {
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                    } else {
                        tokio::time::sleep(Duration::from_secs(delay)).await;
                        delay = (2 * delay).min(15);
                    }
                }
            });
        }
        let _ = waiters.join_next().await;
        Err(io::Error::other("Koi accept worker stopped"))
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
        path::Path,
    };
    use tokio::net::{UnixListener, UnixStream};
    const PATH: &str = "/var/run/koi-member-s2.sock";

    struct Bound {
        listener: UnixListener,
        inode: u64,
        _lock: fs::File,
    }
    impl Drop for Bound {
        fn drop(&mut self) {
            if fs::symlink_metadata(PATH)
                .is_ok_and(|m| m.file_type().is_socket() && m.ino() == self.inode)
            {
                let _ = fs::remove_file(PATH);
            }
        }
    }
    async fn bind() -> io::Result<Bound> {
        use std::os::unix::fs::OpenOptionsExt;
        if UnixStream::pair()?.0.peer_cred()?.uid() != 0 {
            return Err(denied());
        }
        for dir in Path::new("/var/run").canonicalize()?.ancestors() {
            let meta = fs::symlink_metadata(dir)?;
            if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
                return Err(denied());
            }
        }
        // Serialize stale recovery across overlapping S² starts. The trusted
        // parent is not writable by unprivileged users. Keep the lock inode.
        let lock = format!("{PATH}.lock");
        if let Ok(meta) = fs::symlink_metadata(&lock)
            && (!meta.is_file() || meta.uid() != 0 || meta.mode() & 0o077 != 0)
        {
            return Err(denied());
        }
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(lock)?;
        lock.try_lock()?;
        if let Ok(meta) = fs::symlink_metadata(PATH) {
            if !meta.file_type().is_socket() || meta.uid() != 0 {
                return Err(denied());
            }
            match UnixStream::connect(PATH).await {
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(PATH)?,
                _ => return Err(io::ErrorKind::AddrInUse.into()),
            }
        }
        let listener = UnixListener::bind(PATH)?;
        fs::set_permissions(PATH, fs::Permissions::from_mode(0o600))?;
        Ok(Bound {
            listener,
            inode: fs::symlink_metadata(PATH)?.ino(),
            _lock: lock,
        })
    }
    pub(super) async fn listen(app: Router, lookup: MemberLookup) -> io::Result<()> {
        let bound = bind().await?;
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _ = tasks.join_next(), if !tasks.is_empty() => (),
                next = bound.listener.accept(), if tasks.len()<64 => {
                    let (s,_) = next?;
                    if s.peer_cred().is_ok_and(|c| c.uid()==0) {
                        tasks.spawn(serve(s, app.clone(), lookup.clone()));
                    }
                }
            }
        }
    }
}

pub(super) async fn run(app: Router, lookup: Option<MemberLookup>) {
    if let Some(lookup) = lookup
        && let Err(e) = platform::listen(app, lookup).await
    {
        eprintln!("S² Koi member listener unavailable: {e}");
    }
    std::future::pending().await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_member_only() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let line = format!("KOI/2 member s2.test.lab {a} {b}\n");
        assert!(validate(&line, "s2.test.lab", &b));
        for bad in [
            line.replace("member", "local"),
            line.replace(&a, &b),
            line.replace("test", "other"),
            line.replace(&b, &"c".repeat(64)),
            line.replace(&a, &a.to_uppercase()),
            line.replace('\n', "\r\n"),
        ] {
            assert!(!validate(&bad, "s2.test.lab", &b));
        }
    }
    #[tokio::test]
    async fn handoff_binds_each_request() {
        let app =
            Router::new().route(
                "/",
                axum::routing::get(
                    |axum::Extension(Ingress(ring)): axum::Extension<Ingress>| async move {
                        ring.as_str()
                    },
                ),
            );
        let line = format!(
            "KOI/2 member s2.test.lab {} {}\n",
            "a".repeat(64),
            "b".repeat(64)
        );
        for (host, ok) in [
            ("s2.test.lab", true),
            ("localhost", false),
            ("s2.test.lab\r\nX-Koi-Caller: local", false),
            ("s2.test.lab\r\nOrigin: https://elsewhere", false),
        ] {
            let (mut client, server) = tokio::io::duplex(4096);
            let lookup: MemberLookup =
                std::sync::Arc::new(|| Some(("s2.test.lab".into(), "b".repeat(64))));
            let task = tokio::spawn(serve(server, app.clone(), lookup));
            client
                .write_all(
                    format!("{line}GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                )
                .await
                .unwrap();
            let mut response = String::new();
            client.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with(&format!(
                "READY {line}HTTP/1.1 {}",
                if ok { 200 } else { 403 }
            )));
            assert_eq!(response.ends_with("mesh"), ok);
            task.await.unwrap().unwrap();
        }
    }
}
