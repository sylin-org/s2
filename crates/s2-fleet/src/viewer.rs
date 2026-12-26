//! Single and collection Koi viewers. Each local origin owns one target.
//! Only send its credential to the matching loopback TLS origin.
use super::{FleetFailureKind, KoiBridge, KoiVerifiedTransport, S2Response};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

type Failure = (FleetFailureKind, String);

fn unavailable(reason: &str) -> Failure {
    (
        FleetFailureKind::TransportError,
        format!("protected Koi viewer: {reason}"),
    )
}

#[derive(Clone)]
pub(super) struct Viewer {
    pub target: String,
    expected_url: String,
    token_file: PathBuf,
    pin: Option<Pin>,
}

#[derive(Clone)]
struct Pin {
    viewer_id: String,
    target_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    viewers: Vec<Binding>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    viewer_id: String,
    target: String,
    target_id: String,
    browser_url: String,
    token_file: PathBuf,
}

pub(super) type Config = Result<Vec<Viewer>, &'static str>;
const MAX_CONFIG: u64 = 4 * 1024 * 1024;
const INVALID: &str = "invalid S2_KOI_VIEWERS_FILE: expected version 1 and a nonempty set of distinct viewer bindings";

pub(super) fn from_env() -> Config {
    configure(
        std::env::var_os("S2_KOI_VIEWERS_FILE").map(PathBuf::from),
        std::env::var_os("S2_KOI_VIEWER_URL").map(|url| url.to_string_lossy().into_owned()),
        std::env::var_os("S2_KOI_VIEWER_TOKEN_FILE").map(PathBuf::from),
    )
}

fn configure(file: Option<PathBuf>, url: Option<String>, token: Option<PathBuf>) -> Config {
    match (file, url, token) {
        (None, None, None) => Ok(Vec::new()),
        (None, Some(url), Some(token)) => {
            let v = Viewer::new(&url, token);
            if !v.valid_target() {
                return Err("invalid S2_KOI_VIEWER_URL");
            }
            Ok(vec![v])
        }
        (None, _, _) => Err("set both S2_KOI_VIEWER_URL and S2_KOI_VIEWER_TOKEN_FILE"),
        (Some(path), None, None) => {
            if !path.is_absolute() || !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                return Err("S2_KOI_VIEWERS_FILE must be an absolute path to a regular file");
            }
            let file = std::fs::File::open(path).map_err(|_| INVALID)?;
            let meta = file.metadata().map_err(|_| INVALID)?;
            if !meta.is_file() || meta.len() > MAX_CONFIG {
                return Err(INVALID);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o022 != 0 {
                    return Err("S2_KOI_VIEWERS_FILE must not be writable by group or others");
                }
            }
            let mut bytes = Vec::new();
            file.take(MAX_CONFIG + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| INVALID)?;
            parse(&bytes)
        }
        _ => Err("choose either S2_KOI_VIEWERS_FILE or the single viewer settings"),
    }
}

fn authority(url: &str) -> Option<(&str, u16)> {
    let host = url.strip_prefix("https://")?;
    match host.split_once(':') {
        None => Some((host, 443)),
        Some((name, raw)) => {
            let port = raw.parse::<u16>().ok()?;
            (port != 0 && port != 443 && raw == port.to_string()).then_some((name, port))
        }
    }
}

fn parse(bytes: &[u8]) -> Config {
    if bytes.len() > MAX_CONFIG as usize {
        return Err(INVALID);
    }
    let manifest: Manifest = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    if manifest.version != 1 || manifest.viewers.is_empty() {
        return Err(INVALID);
    }
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    let mut keys = HashSet::new();
    let mut files = HashSet::new();
    let mut viewers = Vec::new();
    for entry in manifest.viewers {
        let mut viewer = Viewer::new(&entry.browser_url, entry.token_file);
        let (host, _) = authority(&viewer.expected_url).ok_or(INVALID)?;
        let path = &viewer.token_file;
        if !label(&entry.viewer_id)
            || !hex(&entry.target_id, 64)
            || !viewer.valid_target()
            || viewer.target != entry.target
            || !host.split('.').all(label)
            || host.split('.').count() < 5
            || !path.is_absolute()
            || path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            || !ids.insert(entry.viewer_id.clone())
            || !names.insert(entry.target)
            || !keys.insert(entry.target_id.clone())
            || !files.insert(path.canonicalize().unwrap_or_else(|_| path.clone()))
        {
            return Err(INVALID);
        }
        viewer.pin = Some(Pin {
            viewer_id: entry.viewer_id,
            target_id: entry.target_id,
        });
        viewers.push(viewer);
    }
    viewers.sort_unstable_by(|a, b| a.target.cmp(&b.target));
    Ok(viewers)
}

#[derive(Deserialize)]
pub(crate) struct Status {
    instance_id: String,
    #[serde(flatten)]
    entry: Entry,
}

#[derive(Deserialize, PartialEq)]
struct Entry {
    viewer_id: Option<String>,
    target_id: Option<String>,
    route: Option<Route>,
}

#[derive(Deserialize)]
struct Snapshot {
    instance_id: String,
    viewers: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(from = "Snapshot")]
pub(crate) struct Inventory {
    instance_id: String,
    by_id: HashMap<String, Option<Entry>>,
}

impl From<Snapshot> for Inventory {
    fn from(snapshot: Snapshot) -> Self {
        let mut by_id = HashMap::with_capacity(snapshot.viewers.len());
        for row in snapshot.viewers {
            if let Some(id) = &row.viewer_id {
                // Duplicate IDs are ambiguous, including three or more copies.
                by_id
                    .entry(id.clone())
                    .and_modify(|e| *e = None)
                    .or_insert(Some(row));
            }
        }
        Self {
            instance_id: snapshot.instance_id,
            by_id,
        }
    }
}

impl Inventory {
    fn matches(&self, status: &Status) -> bool {
        self.instance_id == status.instance_id
            && status
                .entry
                .viewer_id
                .as_ref()
                .and_then(|id| self.by_id.get(id))
                .and_then(Option::as_ref)
                == Some(&status.entry)
    }
}

#[derive(Deserialize, PartialEq)]
struct Route {
    version: u32,
    mode: String,
    state: String,
    generation: Option<String>,
    fqdn: Option<String>,
    browser_url: Option<String>,
}

pub(super) struct Origin {
    pub url: String,
    pub resolve: String,
}

pub(super) fn label(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(super) fn hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Viewer {
    pub(super) fn new(url: &str, token_file: PathBuf) -> Self {
        let target = url
            .strip_prefix("https://s2.")
            .and_then(|s| s.split_once(".via."))
            .map_or("", |(id, _)| id);
        Self {
            target: target.to_owned(),
            expected_url: url.strip_suffix('/').unwrap_or(url).to_owned(),
            token_file,
            pin: None,
        }
    }

    pub fn valid_target(&self) -> bool {
        label(&self.target) && !matches!(self.target.as_str(), "all" | "this")
    }

    fn origin(&self, status: Status, machine: &str, suffix: &str) -> Result<Origin, Failure> {
        if status
            .entry
            .route
            .as_ref()
            .is_some_and(|r| r.state == "unavailable")
        {
            return Err(unavailable("configured viewer is unavailable"));
        }
        if let Some(pin) = &self.pin {
            if status.entry.viewer_id.as_ref() != Some(&pin.viewer_id)
                || status.entry.target_id.as_ref() != Some(&pin.target_id)
            {
                return Err(unavailable("viewer ID or pinned target key mismatch"));
            }
        } else if status.entry.viewer_id.is_some() || status.entry.target_id.is_some() {
            return Err(unavailable(
                "unexpected collection response for single viewer",
            ));
        }
        let route = status.entry.route.ok_or_else(|| unavailable("disabled"))?;
        if status.instance_id.trim().is_empty()
            || !self.valid_target()
            || !label(machine)
            || machine == self.target
            || !suffix.split('.').all(label)
            || route.version != 1
            || route.mode != "verified-v1"
            || route.state != "listening"
            || !route.generation.as_deref().is_some_and(|s| hex(s, 32))
        {
            return Err(unavailable(
                "expected a listening verified-v1 viewer with a live generation",
            ));
        }
        let target = &self.target;
        let fqdn = format!("s2.protected.{target}.{suffix}");
        if route.fqdn.as_deref() != Some(fqdn.as_str()) {
            return Err(unavailable(
                "protected route does not match configured S² target",
            ));
        }
        let host = format!("s2.{target}.via.{machine}.{suffix}");
        let url = route
            .browser_url
            .as_deref()
            .and_then(|s| s.strip_suffix('/'))
            .ok_or_else(|| unavailable("missing viewer origin"))?;
        if url != self.expected_url {
            return Err(unavailable("viewer origin changed since configuration"));
        }
        let (_, port) = authority(url)
            .filter(|(name, _)| *name == host)
            .ok_or_else(|| unavailable("unexpected viewer origin"))?;
        Ok(Origin {
            url: url.to_owned(),
            resolve: format!("{host}:{port}:127.0.0.1"),
        })
    }

    pub fn resolve_in(
        &self,
        koi: &KoiBridge,
        ctx: &super::KoiSpaceContext,
    ) -> Result<Origin, Failure> {
        self.resolve_checked(koi, Some(ctx), None)
    }

    fn resolve_checked(
        &self,
        koi: &KoiBridge,
        ctx: Option<&super::KoiSpaceContext>,
        inventory: Option<&Inventory>,
    ) -> Result<Origin, Failure> {
        let status = koi
            .viewer_status(self.pin.as_ref().map(|pin| pin.viewer_id.as_str()))
            .ok_or_else(|| unavailable("local status unavailable or unsupported"))?;
        if inventory.is_some_and(|snapshot| !snapshot.matches(&status)) {
            return Err(unavailable("viewer missing or changed during discovery"));
        }
        if let Some(pin) = &self.pin {
            if !koi.viewer_member(&self.target, &pin.target_id) {
                return Err(unavailable(
                    "pinned target absent from the current verified roster",
                ));
            }
            let (machine, suffix) = koi
                .viewer_labels()
                .ok_or_else(|| unavailable("local Koi identity unavailable"))?;
            return self.origin(status, &machine, &suffix);
        }
        let ctx = ctx.ok_or_else(|| unavailable("local Koi is unavailable"))?;
        if ctx.roster_stale || !ctx.verified_set.contains(&self.target) {
            return Err(unavailable(
                "target absent from the current verified roster",
            ));
        }
        self.origin(
            status,
            &ctx.summary.machine_name.to_ascii_lowercase(),
            &ctx.summary.suffix.to_ascii_lowercase(),
        )
    }

    pub fn post(
        &self,
        koi: &KoiBridge,
        payload: &impl serde::Serialize,
        connect: Duration,
        read: Duration,
    ) -> Result<(S2Response, String), Failure> {
        let ctx = if self.pin.is_none() {
            koi.fetch_space_context()
        } else {
            None
        };
        let origin = self.resolve_checked(koi, ctx.as_ref(), None)?;
        self.post_to(koi, origin, payload, connect, read)
    }

    fn post_to(
        &self,
        koi: &KoiBridge,
        origin: Origin,
        payload: &impl serde::Serialize,
        connect: Duration,
        read: Duration,
    ) -> Result<(S2Response, String), Failure> {
        let payload =
            serde_json::to_vec(payload).map_err(|_| unavailable("could not encode query"))?;
        let token = read_token(&self.token_file)?;
        // Use this local Koi instance's current CA, including after a space change.
        let transport = KoiVerifiedTransport::new(koi.clone());
        let response = transport.post_json_verified_classified(
            &origin.url,
            &payload,
            connect,
            read,
            Some((&origin, &token)),
        )?;
        Ok((response, origin.url))
    }
}

/// Fetch cards using a bounded pool and one inventory snapshot. A stale
/// binding fails only its own slot. Execution reads fresh per-ID status.
pub(super) fn discover(
    provider: &super::MdnsFleetProvider,
    selected: &[&Viewer],
    all: bool,
) -> Vec<Result<s2_spec::MachineCard, s2_engine::FleetHostFailure>> {
    if selected.is_empty() {
        return Vec::new();
    }
    let koi = &provider.koi;
    let needs_inventory = all && selected.iter().any(|v| v.pin.is_some());
    let inventory = if needs_inventory {
        koi.viewer_inventory()
    } else {
        None
    };
    let context = if selected.iter().any(|v| v.pin.is_none()) {
        koi.fetch_space_context()
    } else {
        None
    };
    let connect = provider.exec_connect_timeout;
    let read = provider.exec_read_timeout;
    let fetch = |viewer: &Viewer| {
        if needs_inventory && inventory.is_none() {
            return Err(unavailable("viewer collection unavailable or unsupported"));
        }
        let origin = viewer.resolve_checked(koi, context.as_ref(), inventory.as_ref())?;
        let (response, url) = viewer.post_to(
            koi,
            origin,
            &super::ExecRequest { cmd: "card" },
            connect,
            read,
        )?;
        if let S2Response::Card(mut card) = response
            && card.id.eq_ignore_ascii_case(&viewer.target)
        {
            card.trust = s2_spec::CardTrust::Verified;
            card.https_url = url;
            return Ok(card);
        }
        Err((
            FleetFailureKind::InvalidResponse,
            "protected viewer returned an unexpected machine card".into(),
        ))
    };
    bounded_map(selected, |viewer| {
        std::panic::catch_unwind(|| fetch(viewer))
            .unwrap_or_else(|_| Err(unavailable("card worker failed")))
            .map_err(|(kind, error)| s2_engine::FleetHostFailure {
                host: viewer.target.clone(),
                kind,
                error,
            })
    })
}

// Keep workers busy independently. A slow first viewer must not delay the
// next batch. Return outcomes in input order regardless of completion order.
pub(super) fn bounded_map<T: Sync, R: Send + Sync>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    use std::sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    };
    let next = AtomicUsize::new(0);
    let results: Vec<_> = items.iter().map(|_| OnceLock::new()).collect();
    std::thread::scope(|scope| {
        for _ in 0..items.len().min(s2_spec::DEFAULT_FLEET_MAX_CONCURRENCY) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    results[i].get_or_init(|| f(item));
                }
            });
        }
    });
    results
        .into_iter()
        .map(|r| r.into_inner().expect("completed card job"))
        .collect()
}

fn read_token(path: &Path) -> Result<String, Failure> {
    let bad = || {
        unavailable(
            "expected a private S2_KOI_VIEWER_TOKEN_FILE containing 64 lowercase hex digits",
        )
    };
    if !path.is_absolute() || !path.symlink_metadata().map_err(|_| bad())?.is_file() {
        return Err(bad());
    }
    let file = std::fs::File::open(path).map_err(|_| bad())?;
    let meta = file.metadata().map_err(|_| bad())?;
    if !meta.is_file() || meta.len() > 66 {
        return Err(bad());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(bad());
        }
    }
    let mut raw = String::new();
    file.take(67).read_to_string(&mut raw).map_err(|_| bad())?;
    let token = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(&raw);
    if !hex(token, 64) {
        return Err(bad());
    }
    Ok(token.to_owned())
}

// curl's config parser accepts a quoted, escaped string. Both values go
// through an anonymous pipe, never argv, environment variables or temp files.
pub(super) fn curl_input(token: &str, payload: &[u8]) -> Result<Vec<u8>, Failure> {
    let data = std::str::from_utf8(payload).map_err(|_| unavailable("invalid JSON payload"))?;
    if !hex(token, 64) || !data.starts_with('{') || data.chars().any(char::is_control) {
        return Err(unavailable("invalid viewer request"));
    }
    let escaped = data.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!("user = \"koi:{token}\"\ndata-binary = \"{escaped}\"\n").into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const URL: &str = "https://s2.node.via.desk.lab.internal:8443/";

    fn status() -> serde_json::Value {
        json!({"instance_id":"instance", "route":{
            "mode":"verified-v1", "version":1, "state":"listening",
            "generation":"a".repeat(32), "fqdn":"s2.protected.node.lab.internal",
            "browser_url":URL
        }})
    }

    fn resolve(url: &str, snapshot: serde_json::Value) -> Result<Origin, Failure> {
        Viewer::new(url, PathBuf::new()).origin(
            serde_json::from_value(snapshot).unwrap(),
            "desk",
            "lab.internal",
        )
    }

    #[test]
    fn requires_exact_local_origin_and_valid_live_status() {
        let origin = resolve(URL, status()).unwrap();
        assert_eq!(
            origin.resolve,
            "s2.node.via.desk.lab.internal:8443:127.0.0.1"
        );
        let mut disabled = status();
        disabled["route"] = json!(null);
        assert!(resolve(URL, disabled).is_err());
        let mut absent = status();
        absent["instance_id"] = json!("");
        assert!(resolve(URL, absent).is_err());
        for (key, value) in [
            ("mode", json!("unsupported")),
            ("version", json!(2)),
            ("generation", json!(null)),
            ("generation", json!("old")),
            ("state", json!("active")),
            ("fqdn", json!("s2.protected.other.lab.internal")),
            (
                "browser_url",
                json!("https://s2.node.via.desk.lab.internal:9443/"),
            ),
        ] {
            let mut snapshot = status();
            snapshot["route"][key] = value;
            assert!(resolve(URL, snapshot).is_err(), "{key}");
        }
        for url in [
            "http://s2.node.via.desk.lab.internal/",
            "https://s2.node.via.desk.lab.internal@other/",
            "https://s2.node.via.desk.lab.internal/route/",
            "https://s2.node.via.desk.lab.internal:0/",
            "https://s2.node.via.desk.lab.internal:08443/",
            "https://s2.node.via.desk.lab.internal.bad/",
            "https://s2.node.via.other.lab.internal/",
            "https://s2.node.via.desk.lab.internal?query/",
        ] {
            let mut snapshot = status();
            snapshot["route"]["browser_url"] = json!(url);
            assert!(resolve(url, snapshot).is_err());
        }
        let url = "https://s2.node.via.desk.lab.internal/";
        let mut snapshot = status();
        snapshot["route"]["browser_url"] = json!(url);
        assert!(
            resolve(url, snapshot)
                .unwrap()
                .resolve
                .ends_with(":443:127.0.0.1")
        );
    }

    #[test]
    fn credential_file_is_bounded_private_and_reread() {
        let file = std::env::temp_dir().join(format!("s2-viewer-test-{}", std::process::id()));
        let mut opts = std::fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        drop(opts.open(&file).unwrap());
        for line in ["", "\n", "\r\n"] {
            let token = "f".repeat(64);
            std::fs::write(&file, format!("{token}{line}")).unwrap();
            assert_eq!(read_token(&file).unwrap(), token);
        }
        for bad in [
            "F".repeat(64),
            "0".repeat(63),
            "a".repeat(67),
            format!("{}\n\n", "1".repeat(64)),
        ] {
            std::fs::write(&file, &bad).unwrap();
            assert!(!read_token(&file).unwrap_err().1.contains(&bad));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&file, "a".repeat(64)).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(read_token(&file).is_err());
        }
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn curl_config_keeps_json_on_one_line_and_rejects_control_characters() {
        let token = "b".repeat(64);
        let payload = json!({"cmd":"a \"b\" \\ c\nsecond"});
        let input = curl_input(&token, &serde_json::to_vec(&payload).unwrap()).unwrap();
        let text = std::str::from_utf8(&input).unwrap();
        assert_eq!(text.lines().count(), 2);
        let quoted = text
            .lines()
            .nth(1)
            .unwrap()
            .strip_prefix("data-binary = ")
            .unwrap();
        let decoded: String = serde_json::from_str(quoted).unwrap();
        assert_eq!(decoded, payload.to_string());
        assert!(curl_input(&token, b"{}\n").is_err());
        assert!(curl_input(&token, b"@file").is_err());
    }

    fn bindings(n: usize) -> serde_json::Value {
        let rows: Vec<_> = (0..n)
            .map(|i| {
                json!({
                    "viewer_id":format!("id-{i}"),
                    "target":format!("node-{i}"),
                    "target_id":format!("{i:064x}"),
                    "browser_url":format!("https://s2.node-{i}.via.desk.lab.internal:8443/"),
                    "token_file":std::env::temp_dir().join(format!("test-credential-{i}"))
                })
            })
            .collect();
        json!({"version":1,"viewers":rows})
    }

    #[test]
    fn shared_ports_require_unique_pins_targets_ids_and_files() {
        for count in [0, 1, 2, 16, 17, 512] {
            assert_eq!(
                parse(bindings(count).to_string().as_bytes()).is_ok(),
                count > 0
            );
        }
        let mut mixed = bindings(3);
        mixed["viewers"][1]["browser_url"] = json!("https://s2.node-1.via.desk.lab.internal:8444/");
        assert!(parse(mixed.to_string().as_bytes()).is_ok());
        for key in [
            "viewer_id",
            "target",
            "target_id",
            "browser_url",
            "token_file",
        ] {
            let mut doc = bindings(2);
            doc["viewers"][1][key] = doc["viewers"][0][key].clone();
            assert!(parse(doc.to_string().as_bytes()).is_err(), "{key}");
        }
        for (field, bad) in [
            ("viewer_id", "../node"),
            ("viewer_id", "Upper"),
            ("target", "other"),
            ("target_id", "abcd"),
            ("token_file", "relative"),
            ("token", "inline-value"),
            (
                "browser_url",
                "https://s2.node-1.via.desk.lab.internal:08443/",
            ),
            (
                "browser_url",
                "https://s2.node-1.via.desk.lab.internal:9443/path",
            ),
            (
                "browser_url",
                "https://s2.node-1.via.desk.lab.internal@elsewhere/",
            ),
        ] {
            let mut doc = bindings(2);
            doc["viewers"][1][field] = json!(bad);
            assert!(parse(doc.to_string().as_bytes()).is_err(), "{field}");
        }
        assert!(parse(&vec![b' '; MAX_CONFIG as usize + 1]).is_err());
        assert!(configure(Some("collection".into()), Some(URL.into()), None).is_err());
        assert!(configure(None, None, None).unwrap().is_empty());
    }

    #[test]
    fn discovery_is_bounded_and_continues_past_a_slow_first_viewer() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        use std::sync::{Mutex, mpsc};
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let (tx, rx) = mpsc::channel();
        let rx = Mutex::new(rx);
        let items: Vec<_> = (0..100).collect();
        let results = bounded_map(&items, |&i| {
            peak.fetch_max(active.fetch_add(1, SeqCst) + 1, SeqCst);
            if i == 0 {
                rx.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
            } else if i == 99 {
                tx.send(()).unwrap();
            }
            active.fetch_sub(1, SeqCst);
            i
        });
        assert_eq!(items, results);
        assert!(peak.load(SeqCst) <= s2_spec::DEFAULT_FLEET_MAX_CONCURRENCY);
    }

    #[test]
    fn per_id_status_must_match_inventory_pin_and_generation() {
        let parsed = parse(bindings(2).to_string().as_bytes()).unwrap();
        let viewer = &parsed[0];
        let mut one = status();
        one["viewer_id"] = json!("id-0");
        one["target_id"] = json!(format!("{:064x}", 0));
        one["route"]["fqdn"] = json!("s2.protected.node-0.lab.internal");
        one["route"]["browser_url"] = json!("https://s2.node-0.via.desk.lab.internal:8443/");
        let inventory:Inventory=serde_json::from_value(json!({
            "instance_id":"instance","viewers":[{"viewer_id":"id-1","target_id":null,"route":null},one]
        })).unwrap();
        let decode = |v: &serde_json::Value| serde_json::from_value::<Status>(v.clone()).unwrap();
        assert!(inventory.matches(&decode(&one)));
        assert!(viewer.origin(decode(&one), "desk", "lab.internal").is_ok());
        for field in ["instance_id", "target_id", "viewer_id"] {
            let mut bad = one.clone();
            bad[field] = json!("changed");
            assert!(!inventory.matches(&decode(&bad)));
            if field != "instance_id" {
                assert!(viewer.origin(decode(&bad), "desk", "lab.internal").is_err());
            }
        }
        let mut changed = one.clone();
        changed["route"]["generation"] = json!("b".repeat(32));
        assert!(!inventory.matches(&decode(&changed)));
        let duplicates: Inventory =
            serde_json::from_value(json!({"instance_id":"instance","viewers":[one,one]})).unwrap();
        assert!(!duplicates.matches(&decode(&one)));
        assert!(
            viewer
                .origin(decode(&status()), "desk", "lab.internal")
                .is_err()
        );
    }

    #[test]
    fn collection_unavailable_never_downgrades_or_omits_configured_targets() {
        use super::super::MdnsFleetProvider;
        use s2_engine::FleetProvider;
        let mut provider =
            MdnsFleetProvider::with_config(Duration::ZERO, vec![]).with_koi_url(None);
        provider.viewers = parse(bindings(65).to_string().as_bytes());
        let (cards, failed) = provider.discover_for_query("all").unwrap();
        assert!(cards.is_empty());
        assert_eq!(failed.len(), 65);
        assert!(failed.iter().any(|f| f.host == "node-64"));
        let (_, single) = provider.discover_for_query("NODE-1").unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].host, "node-1");
        provider.viewers = Err(INVALID);
        assert!(provider.discover_for_query("all").is_err());
    }
}
