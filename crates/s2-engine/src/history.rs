//! Explicit local history. The blocking driver starts no worker thread.
//! Only the owner of a handle can append or read raw journal payloads.
use crate::{
    DEFAULT_WIRE_LIMITS, DomainQuery, S2Engine, S2Error, S2Response, permits::permit_for_ring,
};
use linqr::prelude::{LinqSource, Queryable};
use linqr_sqlite::{Db, Sqlite, SqliteDriver, quote_ident};
use linqr_wire::{Questions, WireQuery, WireResponse};
use s2_spec::{
    CanonicalDomain, DeviceRecord, HostSnapshot, MemoryPool, MetricSample, MutationReceipt,
    PolicyVerb, ProcessRecord, S2StreamEvent, ServiceRecord, SocketBinding, StorageVolume,
    TrustRing,
};
use std::path::Path;

const DEFAULT_CAPACITY: usize = 10_000;
type Database = Db<'static, SqliteDriver>;

fn failure(e: impl std::fmt::Display) -> S2Error {
    S2Error::Adapter(format!("history: {e}"))
}

fn invalid(domain: CanonicalDomain, e: impl std::fmt::Display) -> S2Error {
    S2Error::Query {
        domain: domain.name().into(),
        message: format!("History query: {e}"),
        hint: "Use a telemetry collection with permitted fields and explicit ordering.".into(),
    }
}

#[derive(Queryable, Debug)]
pub struct Record {
    #[linqr(key)]
    pub sequence: i64,
    pub recorded_at_ms: u64,
    pub category: String,
    pub source: String,
    pub payload: Option<String>,
}

pub struct History {
    db: Database,
}

fn schema_sql(db: &Database, name: &str) -> Result<Option<String>, S2Error> {
    db.with_connection(|conn| {
        conn.query_row(
            "SELECT (SELECT sql FROM sqlite_schema WHERE type='table' AND name=?1)",
            [name],
            |row| row.get(0),
        )
    })
    .map_err(failure)?
    .map_err(failure)
}

fn verify<T: Queryable>(db: &Database, name: &str, fresh: bool) -> Result<(), S2Error> {
    if fresh {
        db.create_table_named::<T>(name).map_err(failure)?;
    }
    db.blocking()
        .dataset_named::<T>(name)
        .verify()
        .map_err(failure)
}

// Live entity IDs are unique within one snapshot, not across time. LinqR validates
// and encodes each input. A trigger moves its columns to a sequence-keyed archive
// inside the same insert savepoint. Only fixed domain names reach this function.
fn prepare<T: Queryable>(
    db: &Database,
    name: &str,
    fresh: bool,
    writable: bool,
) -> Result<(), S2Error> {
    let input = format!("input_{name}");
    verify::<T>(db, &input, fresh)?;
    let fields = db
        .with_connection(|conn| {
            conn.query_row(
            "SELECT group_concat(printf('\"%w\" %s',name,type), ', ') FROM pragma_table_info(?1)",
            [&input], |row| row.get::<_, String>(0))
        })
        .map_err(failure)?
        .map_err(failure)?;
    let ddl = format!(
        "CREATE TABLE {} (sample_sequence INTEGER PRIMARY KEY, {fields})",
        quote_ident(name)
    );
    match schema_sql(db, name)? {
        None if fresh => db.execute_batch(&ddl).map_err(failure)?,
        None => return Err(failure(format!("missing history table {name}"))),
        Some(existing) if existing != ddl => {
            return Err(failure(format!("schema drift on {name}")));
        }
        _ => {}
    }
    if !writable {
        return Ok(());
    }
    db.execute_batch(&format!(r#"
        CREATE TEMP TRIGGER capture_{name} AFTER INSERT ON "{input}" BEGIN
            INSERT INTO journal(recorded_at_ms, category, source)
            VALUES (CAST(unixepoch('subsec') * 1000 AS INTEGER), 'sample', '{name}');
            INSERT INTO "{name}" SELECT last_insert_rowid(), * FROM "{input}" WHERE rowid = NEW.rowid;
            DELETE FROM "{input}" WHERE rowid = NEW.rowid;
        END;
        CREATE TEMP TRIGGER expire_{name} AFTER DELETE ON journal
        WHEN OLD.source = '{name}' AND OLD.category = 'sample' BEGIN
            DELETE FROM "{name}" WHERE sample_sequence = OLD.sequence;
        END;
    "#)).map_err(failure)
}

impl History {
    pub fn open(path: impl AsRef<Path>, capacity: usize) -> Result<Self, S2Error> {
        if capacity == 0 || capacity > i64::MAX as usize {
            return Err(failure("capacity must be a positive SQLite integer"));
        }
        Self::connect(path.as_ref(), Some(capacity))
    }

    fn connect(path: &Path, capacity: Option<usize>) -> Result<Self, S2Error> {
        let db = Sqlite::open(path).map_err(failure)?;
        let writable = capacity.is_some();
        db.execute_batch(if writable {
            "BEGIN IMMEDIATE"
        } else {
            "PRAGMA query_only=ON; BEGIN"
        })
        .map_err(failure)?;
        let fresh = db
            .with_connection(|conn| {
                conn.query_row(
                    "SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema WHERE type='table')",
                    [],
                    |row| row.get::<_, bool>(0),
                )
            })
            .map_err(failure)?
            .map_err(failure)?;
        verify::<Record>(&db, "journal", fresh)?;
        prepare::<ProcessRecord>(&db, "processes", fresh, writable)?;
        prepare::<ServiceRecord>(&db, "services", fresh, writable)?;
        prepare::<MemoryPool>(&db, "memory", fresh, writable)?;
        prepare::<StorageVolume>(&db, "storage", fresh, writable)?;
        prepare::<DeviceRecord>(&db, "devices", fresh, writable)?;
        prepare::<SocketBinding>(&db, "sockets", fresh, writable)?;
        prepare::<MetricSample>(&db, "metrics", fresh, writable)?;
        if let Some(capacity) = capacity {
            db.execute_batch(&format!(
                "
            DELETE FROM journal WHERE sequence IN
                (SELECT sequence FROM journal ORDER BY sequence DESC LIMIT -1 OFFSET {capacity});
            CREATE TEMP TRIGGER bound_history AFTER INSERT ON journal BEGIN
                DELETE FROM journal WHERE sequence <= NEW.sequence - {capacity};
            END;"
            ))
            .map_err(failure)?;
        }
        db.execute_batch("COMMIT").map_err(failure)?;
        Ok(Self { db })
    }

    fn default_path() -> Result<std::path::PathBuf, S2Error> {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .filter(|v| !v.is_empty())
            .ok_or_else(|| failure("no home directory"))?;
        Ok(Path::new(&home).join(".s2").join("history.db"))
    }

    pub fn open_default() -> Result<Self, S2Error> {
        let path = Self::default_path()?;
        let mut dir = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
        }
        dir.recursive(true)
            .create(path.parent().expect("history directory"))
            .map_err(failure)?;
        Self::open(path, DEFAULT_CAPACITY)
    }

    fn append(&self, category: &str, payload: &impl serde::Serialize) -> Result<(), S2Error> {
        let json = serde_json::to_string(payload).map_err(failure)?;
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO journal(recorded_at_ms, category, source, payload)
             VALUES (CAST(unixepoch('subsec') * 1000 AS INTEGER), ?1, 'local', ?2)",
                    [category, &json],
                )
            })
            .map_err(failure)?
            .map_err(failure)?;
        Ok(())
    }

    pub fn record_snapshot(&self, snapshot: &HostSnapshot) -> Result<(), S2Error> {
        self.append("snapshot", snapshot)
    }

    pub fn record_receipt(&self, receipt: &MutationReceipt) -> Result<(), S2Error> {
        self.append("receipt", receipt)
    }

    pub fn record_transition(&self, event: &S2StreamEvent) -> Result<(), S2Error> {
        self.append("transition", event)
    }

    /// Owner-only journal. Never expose opaque payloads through the query command.
    pub fn records(&self) -> Result<Vec<Record>, S2Error> {
        self.db
            .blocking()
            .table_named::<Record>("journal")
            .query(Record::rule(|r| r.sequence > 0).test())
            .order_by(|r| r.sequence)
            .all()
            .map_err(failure)
    }

    /// Capture only on explicit request and never from a read-only or remote session.
    pub fn capture(&self, engine: &S2Engine, domain: CanonicalDomain) -> Result<usize, S2Error> {
        if engine.caller_read_only || engine.caller_ring != TrustRing::Local {
            return Err(invalid(
                domain,
                "recording requires a writable local session",
            ));
        }
        authorize(engine, domain)?;
        fn store<T: Queryable>(db: &Database, name: &str, rows: &[T]) -> Result<usize, S2Error> {
            db.insert_named(name, rows).map_err(failure)?;
            Ok(rows.len())
        }
        let db = &self.db;
        let adapter = engine.adapter();
        let name = &format!("input_{}", domain.name());
        match domain {
            CanonicalDomain::Processes => store(db, name, &adapter.processes()?),
            CanonicalDomain::Services => store(db, name, &adapter.services(None)?),
            CanonicalDomain::Memory => store(db, name, &adapter.memory_pools()?),
            CanonicalDomain::Storage => store(db, name, &adapter.storage_volumes()?),
            CanonicalDomain::Devices => store(db, name, &adapter.devices()?.0),
            CanonicalDomain::Sockets => store(db, name, &adapter.sockets()?),
            CanonicalDomain::Metrics => store(db, name, &adapter.metrics()?),
            _ => Err(invalid(domain, "unsupported collection")),
        }
    }

    pub fn query(
        &self,
        engine: &S2Engine,
        domain: CanonicalDomain,
        query: &WireQuery,
    ) -> Result<WireResponse, S2Error> {
        let policy = authorize(engine, domain)?;
        if query.page || query.cursor.is_some() {
            return Err(invalid(
                domain,
                "live cursor keys can repeat across snapshots",
            ));
        }
        macro_rules! ask {
            ($ty:ty) => {{
                let permit = permit_for_ring::<$ty>(domain, engine.caller_ring, &policy);
                let plan = permit
                    .answers(DEFAULT_WIRE_LIMITS)
                    .compile(query)
                    .map_err(|e| invalid(domain, e))?;
                self.db
                    .blocking()
                    .table_named::<$ty>(domain.name())
                    .ask(&plan)
                    .map_err(|e| invalid(domain, e))
            }};
        }
        match domain {
            CanonicalDomain::Processes => ask!(ProcessRecord),
            CanonicalDomain::Services => ask!(ServiceRecord),
            CanonicalDomain::Memory => ask!(MemoryPool),
            CanonicalDomain::Storage => ask!(StorageVolume),
            CanonicalDomain::Devices => ask!(DeviceRecord),
            CanonicalDomain::Sockets => ask!(SocketBinding),
            CanonicalDomain::Metrics => ask!(MetricSample),
            _ => Err(invalid(domain, "unsupported collection")),
        }
    }
}

fn authorize(
    engine: &S2Engine,
    domain: CanonicalDomain,
) -> Result<s2_spec::CapabilityPolicy, S2Error> {
    use CanonicalDomain::*;
    if !matches!(
        domain,
        Processes | Services | Memory | Storage | Devices | Sockets | Metrics
    ) {
        return Err(invalid(domain, "unsupported collection"));
    }
    let policy = engine.policy();
    policy
        .check(
            &format!("system.telemetry.{}", domain.name()),
            PolicyVerb::Read,
            engine.caller_ring,
            engine.caller_read_only,
        )
        .map_err(|d| S2Error::PolicyDenied(Box::new(d)))?;
    Ok(policy)
}

impl S2Engine {
    /// Share an explicitly opened journal with caller-scoped engine clones.
    pub fn with_history(mut self, history: std::sync::Arc<History>) -> Self {
        self.history = Some(history);
        self
    }

    /// Explicit local CLI action. Recording is not a remotely dispatchable command.
    pub fn record_history_domain(&self, name: &str) -> Result<S2Response, S2Error> {
        let domain =
            CanonicalDomain::parse(name).ok_or_else(|| failure("unknown telemetry domain"))?;
        if self.caller_read_only || self.caller_ring != TrustRing::Local {
            return Err(invalid(
                domain,
                "recording requires a writable local session",
            ));
        }
        authorize(self, domain)?;
        let opened;
        let history = match self.history.as_deref() {
            Some(h) => h,
            None => {
                opened = History::open_default()?;
                &opened
            }
        };
        let count = history.capture(self, domain)? as u64;
        Ok(S2Response::ScalarCount {
            domain: domain.name().into(),
            count,
        })
    }

    /// Parse only a telemetry query. A batch, mutation or nested command is never executed.
    pub fn execute_history_tokens(
        &self,
        tail: &[String],
    ) -> Result<(S2Response, Option<crate::S2OutputFormat>), S2Error> {
        let crate::S2Command::Query(dq) = crate::parse_tokens(tail)? else {
            return Err(failure("expected history <telemetry domain> [query]"));
        };
        let format = dq.output_format;
        Ok((self.execute_history(dq)?, format))
    }

    fn execute_history(&self, dq: DomainQuery) -> Result<S2Response, S2Error> {
        let domain = dq.domain;
        if dq.point_key.is_some() || dq.having.is_some() {
            return Err(invalid(
                domain,
                "use a where predicate instead of a point key or having",
            ));
        }
        authorize(self, domain)?;
        let opened;
        let history = match self.history.as_deref() {
            Some(h) => h,
            None if self.caller_ring == TrustRing::Local && !self.caller_read_only => {
                let path = History::default_path()?;
                if !path.is_file() {
                    return Err(invalid(domain, "no history recorded yet"));
                }
                // A read must never shrink an archive created with a custom capacity.
                opened = History::connect(&path, None)?;
                &opened
            }
            None => return Err(invalid(domain, "no history store is attached")),
        };
        let result = history.query(self, domain, &dq.wire_query)?;
        let name = domain.name().to_owned();
        let rows = match result {
            WireResponse::Rows(rows) | WireResponse::Groups(rows) => rows,
            WireResponse::Summary(row) => vec![serde_json::Value::Object(row)],
            WireResponse::Count(count) => {
                return Ok(S2Response::ScalarCount {
                    domain: name,
                    count,
                });
            }
            WireResponse::Exists(exists) => {
                return Ok(S2Response::ScalarExists {
                    domain: name,
                    exists,
                });
            }
            WireResponse::Page(_) => return Err(invalid(domain, "history has no live cursor")),
        };
        let count = WireQuery {
            terminal: Some(linqr_wire::WireTerminal::Count),
            ..Default::default()
        };
        let WireResponse::Count(total) = history.query(self, domain, &count)? else {
            return Err(invalid(domain, "expected count of permitted samples"));
        };
        let total_unfiltered = usize::try_from(total).map_err(failure)?;
        Ok(S2Response::QueryResult {
            domain: name,
            archetype: "History".into(),
            count: rows.len(),
            total_unfiltered,
            rows,
            details: dq.details,
            evidence: None,
            applied_wire_query: dq.wire_query,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FixtureAdapter, parse_domain_query_str};
    use s2_spec::{CapabilityPolicy, PolicyPosture};
    use std::sync::Arc;

    const PROCESSES: CanonicalDomain = CanonicalDomain::Processes;

    fn fixture(capacity: usize) -> (S2Engine, Arc<History>) {
        let history = Arc::new(History::open(":memory:", capacity).unwrap());
        let engine = S2Engine::new(Arc::new(FixtureAdapter)).with_history(history.clone());
        engine.set_policy(CapabilityPolicy::for_posture(PolicyPosture::OpenLanRead));
        (engine, history)
    }

    #[test]
    fn sqlite_history_query_matches_live_memory_query_parity() {
        let (engine, history) = fixture(100);
        history.capture(&engine, PROCESSES).unwrap();
        let processes = engine.adapter().processes().unwrap();
        for text in [
            "where id > 0 orderby id desc take 3 select name,id",
            "count",
            "groupby name aggregate count",
        ] {
            let query = parse_domain_query_str(PROCESSES, text).unwrap().wire_query;
            let permit =
                permit_for_ring::<ProcessRecord>(PROCESSES, TrustRing::Local, &engine.policy());
            let plan = permit.answers(DEFAULT_WIRE_LIMITS).compile(&query).unwrap();
            let live = processes.ask(&plan).unwrap();
            assert_eq!(history.query(&engine, PROCESSES, &query).unwrap(), live);
        }
    }

    #[test]
    fn sqlite_history_enforces_ring_buffer_row_cap() {
        let (engine, history) = fixture(2);
        for _ in 0..3 {
            assert!(matches!(
                engine.record_history_domain("processes").unwrap(),
                S2Response::ScalarCount { count: 1, .. }
            ));
        }
        let records = history.records().unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].sequence, 2);
        assert!(matches!(
            engine.execute_str("history processes count").unwrap(),
            S2Response::ScalarCount { count: 2, .. }
        ));
    }

    #[test]
    fn sqlite_history_journal_eviction_is_shared_across_record_kinds() {
        let (engine, history) = fixture(3);
        history.capture(&engine, PROCESSES).unwrap();
        let adapter = engine.adapter().as_ref();
        let snapshot = crate::capture_host_snapshot(adapter).unwrap();
        history.record_snapshot(&snapshot).unwrap();
        let service = adapter.services(None).unwrap().remove(0);
        let receipt = adapter
            .service_verb(&service.id, s2_spec::ServiceVerb::restart, true)
            .unwrap();
        history.record_receipt(&receipt).unwrap();
        let event = S2StreamEvent {
            seq: 1,
            timestamp_ms: 123,
            domain: "processes".into(),
            event: s2_spec::StreamEventKind::changed,
            key: "synthetic".into(),
            changed_fields: vec!["name".into()],
            row: serde_json::json!({"name":"sample"}),
        };
        history.record_transition(&event).unwrap();
        let records = history.records().unwrap();
        assert_eq!(
            records
                .iter()
                .map(|r| r.category.as_str())
                .collect::<Vec<_>>(),
            ["snapshot", "receipt", "transition"]
        );
        assert_eq!(
            records[2].payload.as_deref().unwrap(),
            serde_json::to_string(&event).unwrap()
        );
        assert!(matches!(
            engine.execute_str("history processes count").unwrap(),
            S2Response::ScalarCount { count: 0, .. }
        ));
    }

    #[test]
    fn sqlite_history_reopens_and_rejects_schema_drift() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!(
            "history-{}-{}.db",
            std::process::id(),
            crate::adapter::now_epoch_ms()
        ));
        let engine = S2Engine::new(Arc::new(FixtureAdapter));
        let store = History::open(&path, 4).unwrap();
        store.capture(&engine, PROCESSES).unwrap();
        drop(store);
        let reader = History::connect(&path, None).unwrap();
        assert_eq!(reader.records().unwrap().len(), 1);
        assert!(reader.capture(&engine, PROCESSES).is_err());
        drop(reader);
        let store = History::open(&path, 4).unwrap();
        assert_eq!(store.records().unwrap().len(), 1);
        store
            .db
            .execute_batch("ALTER TABLE journal RENAME COLUMN source TO broken")
            .unwrap();
        drop(store);
        let reopened = History::open(&path, 4);
        std::fs::remove_file(&path).unwrap();
        assert!(reopened.is_err());
    }

    #[test]
    fn sqlite_history_telemetry_collections_preserve_live_projections() {
        use CanonicalDomain::*;
        let (engine, history) = fixture(256);
        for domain in [Services, Devices, Sockets, Storage, Memory, Metrics] {
            history.capture(&engine, domain).unwrap();
            let cmd = format!("{} orderby id select id", domain.name());
            let S2Response::QueryResult { rows: live, .. } = engine.execute_str(&cmd).unwrap()
            else {
                panic!()
            };
            let S2Response::QueryResult { rows, .. } =
                engine.execute_str(&format!("history {cmd}")).unwrap()
            else {
                panic!()
            };
            assert_eq!(rows, live, "{cmd}");
        }
    }

    #[test]
    fn sqlite_history_enforces_lan_ring_veiling() {
        let (engine, history) = fixture(2);
        history.capture(&engine, PROCESSES).unwrap();
        let lan = engine.for_caller(TrustRing::Lan, true);
        let get = |e: &S2Engine, command| {
            let S2Response::QueryResult { rows, .. } = e.execute_str(command).unwrap() else {
                panic!("expected process rows")
            };
            rows
        };
        let rows = get(&lan, "history processes select id,exe_path");
        assert_eq!(rows, get(&lan, "processes select id,exe_path"));
        assert_eq!(rows[0]["exe_path"], "[redacted]");
        assert_ne!(rows, get(&engine, "history processes select id,exe_path"));
        assert!(
            lan.execute_str("history processes where exe_path = probe")
                .is_err()
        );
        assert!(
            lan.execute_str("history processes orderby exe_path")
                .is_err()
        );
        assert!(history.capture(&lan, PROCESSES).is_err());
        assert!(
            engine
                .for_caller(TrustRing::Off, true)
                .execute_str("history processes count")
                .is_err()
        );
    }
}
