use super::*;
use args::{ParseResult, option_value};
#[cfg(feature = "history")]
use s2_engine::history::History;
use std::path::PathBuf;

pub const USAGE: &str = "s2 history [--since 24h] [--domain RESOURCE] [--db PATH] [--json]";
#[cfg(not(feature = "history"))]
const ENABLE: &str = "History requires a build with --features history. Run cargo build --release -p s2-cli --features history.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    since: Option<Duration>,
    domain: Option<String>,
    db: Option<PathBuf>,
}

pub fn parse(args: &[String]) -> ParseResult<Options> {
    let mut query = Options::default();
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let val = option_value(args.next(), flag)?;
        match flag.as_str() {
            "--since"
                if !val.to_ascii_lowercase().ends_with("hz")
                    && !val.to_ascii_lowercase().ends_with("fps") =>
            {
                query.since =
                    Some(s2_engine::parse_duration(val).map_err(|e| (e.to_string(), None))?)
            }
            "--domain" => {
                let resource = s2_spec::ResourcePath::resolve(val).ok_or_else(|| {
                    (
                        format!("Unknown history resource `{val}`"),
                        Some("Use a resource such as service.inventory.".into()),
                    )
                })?;
                query.domain = Some(resource.name().to_owned());
            }
            "--db" => query.db = Some(val.into()),
            _ => return Err((USAGE.into(), None)),
        }
    }
    Ok(query)
}

#[cfg(not(feature = "history"))]
pub fn show(_: Options, _: bool) -> io::Result<()> {
    Err(io::Error::other(ENABLE))
}

#[cfg(feature = "history")]
fn entries(query: Options, now: u64) -> io::Result<Vec<serde_json::Value>> {
    let path = query
        .db
        .map_or_else(|| state_dir().map(|p| p.join("history.db")), Ok)?;
    let db = History::inspect(&path).map_err(io::Error::other)?;
    let cutoff = now.saturating_sub(query.since.map_or(0, |d| d.as_millis() as u64));
    let mut entries = Vec::new();
    for row in db.records().map_err(io::Error::other)? {
        if query.since.is_some() && row.recorded_at_ms < cutoff {
            continue;
        }
        let mut entry = json!({"sequence":row.sequence,"recorded_at_ms":row.recorded_at_ms,"category":row.category,"source":row.source});
        if row.category == "snapshot" {
            let snapshot: s2_spec::HostSnapshot =
                serde_json::from_str(row.payload.as_deref().unwrap_or(""))?;
            let mut anomalies = snapshot.anomaly_keys;
            if let Some(domain) = &query.domain {
                anomalies.retain(|key| key.split(':').next() == Some(domain.as_str()));
                if anomalies.is_empty() {
                    continue;
                }
            }
            entry["anomalies"] = json!(anomalies);
        } else if query.domain.as_ref().is_some_and(|d| d != &row.source) {
            continue;
        }
        entries.push(entry);
    }
    Ok(entries)
}

#[cfg(feature = "history")]
pub fn show(query: Options, json: bool) -> io::Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let rows = entries(query, now)?;
    if json {
        println!("{}", json!(rows));
    } else if rows.is_empty() {
        println!("No matching observations.");
    } else {
        for row in rows {
            println!(
                "{} ms  {}  {}  {}",
                row["recorded_at_ms"],
                row["category"].as_str().unwrap_or_default(),
                row["source"].as_str().unwrap_or_default(),
                row.get("anomalies")
                    .map_or(String::new(), ToString::to_string)
            );
        }
    }
    Ok(())
}

#[cfg(feature = "history")]
fn capture(db: &History, engine: &S2Engine) -> io::Result<()> {
    for domain in [
        "system.process.inventory",
        "system.device.inventory",
        "system.compute.memory.inventory",
        "system.storage.volume.inventory",
        "system.service.inventory",
        "system.network.socket.inventory",
    ] {
        engine
            .check_policy(
                domain,
                s2_spec::PolicyVerb::Read,
                s2_spec::TrustRing::Local,
                false,
            )
            .map_err(io::Error::other)?;
    }
    let sample =
        s2_engine::capture_host_snapshot(engine.adapter().as_ref()).map_err(io::Error::other)?;
    db.record_snapshot(&sample).map_err(io::Error::other)
}

pub async fn open(
    path: Option<PathBuf>,
    engine: Arc<S2Engine>,
) -> io::Result<impl std::future::Future<Output = ()>> {
    #[cfg(not(feature = "history"))]
    {
        let _ = engine;
        if path.is_some() {
            return Err(io::Error::other(ENABLE));
        }
        Ok(std::future::pending())
    }
    #[cfg(feature = "history")]
    {
        let recorder = if let Some(path) = path {
            let engine = engine.clone();
            Some(
                tokio::task::spawn_blocking(move || -> io::Result<_> {
                    let db = History::open(path, 10_000).map_err(io::Error::other)?;
                    capture(&db, &engine)?;
                    Ok(Arc::new(db))
                })
                .await??,
            )
        } else {
            None
        };
        Ok(async move {
            let Some(db) = recorder else {
                return std::future::pending().await;
            };
            loop {
                tokio::time::sleep(Duration::from_secs(300)).await;
                let (db, engine) = (db.clone(), engine.clone());
                if !matches!(
                    tokio::task::spawn_blocking(move || capture(&db, &engine)).await,
                    Ok(Ok(()))
                ) {
                    eprintln!("Unable to record history sample");
                }
            }
        })
    }
}

#[cfg(all(test, feature = "history"))]
#[test]
fn record_and_filter_a_snapshot() {
    let path = std::env::temp_dir().join(format!("s2-journal-{}.db", std::process::id()));
    let engine = S2Engine::new(Arc::new(s2_engine::FixtureAdapter));
    let db = History::open(&path, 4).unwrap();
    capture(&db, &engine).unwrap();
    drop(db);
    assert_eq!(
        parse(&["--domain".into(), "service.inventory".into()])
            .unwrap()
            .domain
            .as_deref(),
        Some("system.service.inventory")
    );
    let mut query = Options {
        db: Some(path.clone()),
        since: Some(Duration::from_secs(86_400)),
        domain: Some("system.service.inventory".into()),
    };
    let rows = entries(query.clone(), 1).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(
        rows[0]["anomalies"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a.as_str().unwrap().starts_with("system.service.inventory:"))
    );
    assert!(entries(query.clone(), u64::MAX).unwrap().is_empty());
    query.domain = Some("absent".into());
    assert!(entries(query, 1).unwrap().is_empty());
    std::fs::remove_file(path).unwrap();
}
