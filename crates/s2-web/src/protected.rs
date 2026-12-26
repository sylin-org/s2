//! Linux consumer of Koi's protected-routes v1 private handoff.
//! A living probe owns one generation. Dropping it cancels every HTTP body.
use super::{Ingress, ServeOptions, build_router_with_options};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{Next, from_fn};
use axum::response::IntoResponse;
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use s2_engine::S2Engine;
use s2_spec::TrustRing;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::timeout;

const DEADLINE: Duration = Duration::from_secs(3);
const MAX_LINE: usize = 384;
const MAX_CONNECTIONS: usize = 33; // 32 Koi sessions plus the registration probe

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn valid_name(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').nth(1) == Some("protected")
        && name.split('.').count() >= 4
        && name.split('.').all(|part| {
            (1..=63).contains(&part.len())
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// Use a service-owned runtime directory. Never follow a socket symlink or
/// unlink a pre-existing endpoint. The service manager owns restart cleanup.
fn bind(path: &Path, koi_uid: u32) -> io::Result<UnixListener> {
    let uid = UnixStream::pair()?.0.peer_cred()?.uid();
    if uid == koi_uid || koi_uid == u32::MAX {
        return Err(io::Error::other("Koi and S² require distinct service UIDs"));
    }
    let parent = path
        .parent()
        .filter(|p| p.is_absolute())
        .ok_or_else(denied)?;
    if parent.canonicalize()? != parent {
        return Err(denied());
    }
    for dir in parent.ancestors() {
        let meta = dir.symlink_metadata()?;
        if !meta.is_dir()
            || (meta.uid() != 0 && meta.uid() != uid)
            || meta.mode() & 0o022 != 0
            || (dir == parent && (meta.uid() != uid || meta.mode() & 0o007 != 0))
        {
            return Err(io::Error::other(
                "expected a private service-owned socket directory",
            ));
        }
    }
    let listener = UnixListener::bind(path)?;
    // A non-root Koi may use the dedicated service group. Peer UID is
    // checked independently before any byte is read.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
    Ok(listener)
}

/// Run the protected listener exclusively. No TCP fallback or advertisement.
pub async fn serve(
    engine: Arc<S2Engine>,
    opts: ServeOptions,
    socket: &Path,
    fqdn: &str,
    koi_uid: u32,
) -> io::Result<()> {
    if !valid_name(fqdn) {
        return Err(io::Error::other(
            "expected <prefix>.protected.<machine>.<suffix>",
        ));
    }
    let listener = bind(socket, koi_uid)?;
    let app = build_router_with_options(engine, opts);
    let channel = Channel {
        fqdn: Arc::from(fqdn),
        koi_uid,
        active: watch::Sender::new(None),
        app,
    };
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                result.map_err(io::Error::other)?;
            }
            next = listener.accept(), if tasks.len() < MAX_CONNECTIONS => {
                let (stream, _) = next?;
                let channel = channel.clone();
                tasks.spawn(async move {
                    // Malformed or abandoned connections do not affect other clients.
                    let _ = channel.handle(stream).await;
                });
            }
        }
    }
}

#[derive(Clone)]
struct Channel {
    fqdn: Arc<str>,
    koi_uid: u32,
    active: watch::Sender<Option<String>>,
    app: axum::Router,
}

struct Probe(watch::Sender<Option<String>>);
impl Drop for Probe {
    fn drop(&mut self) {
        self.0.send_replace(None);
    }
}

enum Role {
    Probe,
    Request(TrustRing),
}

fn parse<'a>(line: &'a str, fqdn: &str) -> io::Result<(Role, &'a str)> {
    let mut fields = line.strip_suffix('\n').ok_or_else(denied)?.split(' ');
    if fields.next() != Some("KOI/1") {
        return Err(denied());
    }
    let role = match fields.next() {
        Some("probe") => Role::Probe,
        Some("local") => Role::Request(TrustRing::Local),
        Some("member") => Role::Request(TrustRing::Mesh),
        _ => return Err(denied()),
    };
    if fields.next() != Some(fqdn) {
        return Err(denied());
    }
    let generation = fields.next().ok_or_else(denied)?;
    if fields.next().is_some()
        || generation.len() != 32
        || !generation
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(denied());
    }
    Ok((role, generation))
}

async fn preface(stream: &mut UnixStream) -> io::Result<String> {
    let mut line = Vec::with_capacity(128);
    for _ in 0..MAX_LINE {
        let byte = stream.read_u8().await?;
        line.push(byte);
        if byte == b'\n' {
            return String::from_utf8(line).map_err(|_| denied());
        }
    }
    Err(denied())
}

impl Channel {
    async fn handle(self, mut stream: UnixStream) -> io::Result<()> {
        if stream.peer_cred()?.uid() != self.koi_uid {
            return Err(denied());
        }
        let line = timeout(DEADLINE, preface(&mut stream)).await??;
        let (role, generation) = parse(&line, &self.fqdn)?;
        let ack = format!("READY {line}");
        match role {
            Role::Probe => {
                if !self.active.send_if_modified(|current| {
                    if current.is_some() {
                        return false;
                    }
                    *current = Some(generation.to_owned());
                    true
                }) {
                    return Err(denied());
                }
                let _probe = Probe(self.active);
                timeout(DEADLINE, stream.write_all(ack.as_bytes())).await??;
                // Any data, EOF or error on this silent channel withdraws it.
                let _ = stream.read_u8().await;
                Ok(())
            }
            Role::Request(ring) => {
                let mut lease = self.active.subscribe();
                if lease.borrow().as_deref() != Some(generation) {
                    return Err(denied());
                }
                let fqdn = self.fqdn;
                let app = self
                    .app
                    .layer(axum::Extension(Ingress(ring)))
                    .layer(from_fn(move |req: axum::extract::Request, next: Next| {
                        let valid = valid_authority(req.headers(), &fqdn, ring)
                            && req.uri().authority().is_none();
                        async move {
                            if valid {
                                next.run(req).await
                            } else {
                                StatusCode::FORBIDDEN.into_response()
                            }
                        }
                    }));
                tokio::select! {
                    biased;
                    _ = lease.changed() => Err(denied()),
                    result = async {
                        stream.write_all(ack.as_bytes()).await?;
                        hyper::server::conn::http1::Builder::new()
                            .timer(hyper_util::rt::TokioTimer::new())
                            .header_read_timeout(Duration::from_secs(10))
                            .serve_connection(TokioIo::new(stream), TowerToHyperService::new(app))
                            .await.map_err(io::Error::other)
                    } => result,
                }
            }
        }
    }
}

fn valid_authority(headers: &HeaderMap, fqdn: &str, ring: TrustRing) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    let Some(host) = hosts.next().and_then(|h| h.to_str().ok()) else {
        return false;
    };
    if hosts.next().is_some()
        || !(host == fqdn || (ring == TrustRing::Local && host == "localhost"))
    {
        return false;
    }
    let mut origins = headers.get_all(header::ORIGIN).iter();
    match origins.next() {
        None => true,
        Some(origin) => origins.next().is_none() && origin == format!("https://{host}").as_str(),
    }
}

#[cfg(test)]
mod tests;
