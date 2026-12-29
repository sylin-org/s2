//! Explicit local history. The blocking driver starts no worker thread.
//! Only the owner of a handle can append or read raw journal payloads.
use crate::{
    DEFAULT_WIRE_LIMITS, DomainQuery, S2Engine, S2Error, S2Response, permits::permit_for_ring,
};
use linqr::prelude::{LinqSource, Queryable};
use linqr_sqlite::{Db, HistoryRetention::MaxRows, HistoryTable, Sqlite, SqliteDriver};
use linqr_wire::{Questions, WireQuery, WireResponse};
use s2_spec::{
    DeviceRecord, HostSnapshot, MemoryPool, MetricSample, MutationReceipt, PolicyVerb,
    ProcessRecord, ResourcePath, S2StreamEvent, ServiceRecord, SocketBinding, StorageVolume,
    TrustRing,
};
use std::path::Path;

const DEFAULT_CAPACITY: usize = 10_000;
type Database = Db<'static, SqliteDriver<linqr::SyncAdapter>>;
type Archive<T> = HistoryTable<linqr::SyncAdapter, T>;

fn failure(e: impl std::fmt::Display) -> S2Error {
    S2Error::Adapter(format!("history: {e}"))
}

fn invalid(domain: ResourcePath, e: impl std::fmt::Display) -> S2Error {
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
    journal: Archive<Record>,
    processes: Archive<ProcessRecord>,
    services: Archive<ServiceRecord>,
    memory: Archive<MemoryPool>,
    storage: Archive<StorageVolume>,
    devices: Archive<DeviceRecord>,
    sockets: Archive<SocketBinding>,
    metrics: Archive<MetricSample>,
    capacity: Option<usize>,
    // Keep other users of this connection outside the multi-table transaction.
    access: std::sync::Mutex<()>,
}

impl History {
    pub fn open(path: impl AsRef<Path>, capacity: usize) -> Result<Self, S2Error> {
        if capacity == 0 || capacity > i64::MAX as usize {
            return Err(failure("capacity must be a positive SQLite integer"));
        }
        Self::connect(path.as_ref(), Some(capacity))
    }

    /// Open the owner journal without creating a missing archive or changing retention.
    pub fn inspect(path: impl AsRef<Path>) -> Result<Self, S2Error> {
        Self::connect(path.as_ref(), None)
    }

    fn connect(path: &Path, capacity: Option<usize>) -> Result<Self, S2Error> {
        if capacity.is_none() && !path.is_file() {
            return Err(failure("missing history archive"));
        }
        let db = Sqlite::open(path).map_err(failure)?.blocking();
        db.execute_batch(if capacity.is_some() {
            "BEGIN IMMEDIATE"
        } else {
            "PRAGMA query_only=ON; BEGIN"
        })
        .map_err(failure)?;
        let fresh = capacity.is_some()
            && db
                .with_connection(|conn| {
                    conn.query_row(
                        "SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema WHERE type='table')",
                        [],
                        |row| row.get::<_, bool>(0),
                    )
                })
                .map_err(failure)?
                .map_err(failure)?;

        // A missing table in an existing archive is drift, even for a writer.
        fn open<T: Queryable>(
            db: &Database,
            name: &str,
            fresh: bool,
            cap: Option<usize>,
        ) -> Result<Archive<T>, S2Error> {
            if !fresh {
                let table = db.open_history_readonly::<T>(name).map_err(failure)?;
                if cap.is_none() {
                    return Ok(table);
                }
            }
            db.open_history(
                name,
                MaxRows(cap.ok_or_else(|| failure("missing history capacity"))?),
            )
            .map_err(failure)
        }
        let history = Self {
            journal: open(&db, "journal", fresh, capacity)?,
            processes: open(&db, "processes", fresh, capacity)?,
            services: open(&db, "services", fresh, capacity)?,
            memory: open(&db, "memory", fresh, capacity)?,
            storage: open(&db, "storage", fresh, capacity)?,
            devices: open(&db, "devices", fresh, capacity)?,
            sockets: open(&db, "sockets", fresh, capacity)?,
            metrics: open(&db, "metrics", fresh, capacity)?,
            db,
            capacity,
            access: std::sync::Mutex::new(()),
        };
        if !fresh && capacity.is_some() {
            history.reconcile()?;
        }
        history.db.execute_batch("COMMIT").map_err(failure)?;
        Ok(history)
    }

    // The journal owns the shared budget. Each domain retains exactly the
    // suffix represented by its remaining sample records, even on a smaller reopen.
    fn reconcile(&self) -> Result<(), S2Error> {
        let counts = self
            .journal
            .table()
            .query(|r| r.category == "sample")
            .group_by(|r| r.source)
            .select(|g| (g.key(), g.count()))
            .all()
            .map_err(failure)?;
        macro_rules! retain {
            ($($name:ident => $domain:ident),+) => {$({
                let name = stringify!($name);
                let keep = counts.iter().find(|(s,_)|s==ResourcePath::$domain.name()).map_or(0,|(_,n)|*n);
                if self.$name.count().map_err(failure)? > keep as u64 {
                    if keep == 0 {
                        // LinqR 0.4 restricts clear_table_named to live tables and
                        // MaxRows rejects zero. count() verified this archive in
                        // the same transaction. Delete only observations, keeping
                        // its schema, sequence and history catalog entry intact.
                        self.db.execute_batch(concat!("DELETE FROM main.", stringify!($name)))
                            .map_err(failure)?;
                    } else {
                        self.trim(&self.$name, name, keep as usize)?;
                    }
                }
            })+};
        }
        retain!(
            processes => PROCESS_INVENTORY,
            services => SERVICE_INVENTORY,
            memory => COMPUTE_MEMORY_INVENTORY,
            storage => STORAGE_VOLUME_INVENTORY,
            devices => DEVICE_INVENTORY,
            sockets => NETWORK_SOCKET_INVENTORY,
            metrics => METRIC_INVENTORY
        );
        Ok(())
    }

    fn trim<T: Queryable>(&self, _: &Archive<T>, name: &str, keep: usize) -> Result<(), S2Error> {
        self.db
            .open_history::<T>(name, MaxRows(keep))
            .map_err(failure)?;
        Ok(())
    }

    fn default_path() -> Result<std::path::PathBuf, S2Error> {
        Ok(s2_spec::directories::state().join("history.db"))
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
        self.write(category, "local", Some(json), || Ok(1))
            .map(|_| ())
    }

    fn write(
        &self,
        category: &str,
        source: &str,
        mut payload: Option<String>,
        append: impl FnOnce() -> Result<usize, S2Error>,
    ) -> Result<usize, S2Error> {
        let cap = self.capacity.ok_or_else(|| failure("read-only archive"))?;
        let _guard = self.access.lock().map_err(failure)?;
        self.db.execute_batch("BEGIN IMMEDIATE").map_err(failure)?;
        let result = (|| {
            let n = append()?;
            let previous = self
                .journal
                .latest_sequence()
                .map_err(failure)?
                .unwrap_or(0);
            let last = previous
                .checked_add(i64::try_from(n).map_err(failure)?)
                .ok_or_else(|| failure("journal sequence exhausted"))?;
            let recorded_at_ms = crate::adapter::now_epoch_ms();
            let records: Vec<_> = (previous..last)
                .map(|seq| Record {
                    sequence: seq + 1,
                    recorded_at_ms,
                    category: category.into(),
                    source: source.into(),
                    payload: payload.take(),
                })
                .collect();
            self.journal.append(&records).map_err(failure)?;
            if last > cap as i64 {
                self.reconcile()?;
            }
            self.db.execute_batch("COMMIT").map_err(failure)?;
            Ok(n)
        })();
        if result.is_err() {
            self.db.execute_batch("ROLLBACK").map_err(failure)?;
        }
        result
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
        let _guard = self.access.lock().map_err(failure)?;
        self.journal
            .table()
            .order_by(|r| r.sequence)
            .all()
            .map_err(failure)
    }

    /// Capture only on explicit request and never from a read-only or remote session.
    pub fn capture(&self, engine: &S2Engine, domain: ResourcePath) -> Result<usize, S2Error> {
        if engine.caller_read_only || engine.caller_ring != TrustRing::Local {
            return Err(invalid(
                domain,
                "recording requires a writable local session",
            ));
        }
        authorize(engine, domain)?;
        let adapter = engine.adapter();
        let name = domain.name();
        macro_rules! store {
            ($table:ident, $read:expr) => {{
                let rows = $read;
                self.write("sample", name, None, || {
                    self.$table.append(&rows).map_err(failure)
                })
            }};
        }
        match domain {
            ResourcePath::PROCESS_INVENTORY => store!(processes, adapter.processes()?),
            ResourcePath::SERVICE_INVENTORY => store!(services, adapter.services(None)?),
            ResourcePath::COMPUTE_MEMORY_INVENTORY => store!(memory, adapter.memory_pools()?),
            ResourcePath::STORAGE_VOLUME_INVENTORY => store!(storage, adapter.storage_volumes()?),
            ResourcePath::DEVICE_INVENTORY => store!(devices, adapter.devices()?.0),
            ResourcePath::NETWORK_SOCKET_INVENTORY => store!(sockets, adapter.sockets()?),
            ResourcePath::METRIC_INVENTORY => store!(metrics, adapter.metrics()?),
            _ => Err(invalid(domain, "unsupported collection")),
        }
    }

    pub fn query(
        &self,
        engine: &S2Engine,
        domain: ResourcePath,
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
            ($table:ident) => {{
                let permit = permit_for_ring(domain, engine.caller_ring, &policy);
                let plan = permit
                    .answers(DEFAULT_WIRE_LIMITS)
                    .compile(query)
                    .map_err(|e| invalid(domain, e))?;
                let _guard = self.access.lock().map_err(failure)?;
                self.$table
                    .table()
                    .ask(&plan)
                    .map_err(|e| invalid(domain, e))
            }};
        }
        match domain {
            ResourcePath::PROCESS_INVENTORY => ask!(processes),
            ResourcePath::SERVICE_INVENTORY => ask!(services),
            ResourcePath::COMPUTE_MEMORY_INVENTORY => ask!(memory),
            ResourcePath::STORAGE_VOLUME_INVENTORY => ask!(storage),
            ResourcePath::DEVICE_INVENTORY => ask!(devices),
            ResourcePath::NETWORK_SOCKET_INVENTORY => ask!(sockets),
            ResourcePath::METRIC_INVENTORY => ask!(metrics),
            _ => Err(invalid(domain, "unsupported collection")),
        }
    }
}

fn authorize(
    engine: &S2Engine,
    domain: ResourcePath,
) -> Result<s2_spec::CapabilityPolicy, S2Error> {
    if !matches!(
        domain,
        ResourcePath::PROCESS_INVENTORY
            | ResourcePath::SERVICE_INVENTORY
            | ResourcePath::COMPUTE_MEMORY_INVENTORY
            | ResourcePath::STORAGE_VOLUME_INVENTORY
            | ResourcePath::DEVICE_INVENTORY
            | ResourcePath::NETWORK_SOCKET_INVENTORY
            | ResourcePath::METRIC_INVENTORY
    ) {
        return Err(invalid(domain, "unsupported collection"));
    }
    let policy = engine.policy();
    policy
        .check(
            domain.name(),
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
            ResourcePath::resolve(name).ok_or_else(|| failure("unknown telemetry domain"))?;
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

    const PROCESSES: ResourcePath = ResourcePath::PROCESS_INVENTORY;

    fn fixture(capacity: usize) -> (S2Engine, Arc<History>) {
        let history = Arc::new(History::open(":memory:", capacity).unwrap());
        let engine = S2Engine::isolated(Arc::new(FixtureAdapter)).with_history(history.clone());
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
                engine
                    .record_history_domain("system.process.inventory")
                    .unwrap(),
                S2Response::ScalarCount { count: 1, .. }
            ));
        }
        let records = history.records().unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].sequence, 2);
        assert!(matches!(
            engine
                .execute_str("history system.process.inventory count")
                .unwrap(),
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
        let receipt = crate::adapter::invoke_service(
            adapter,
            &service.id,
            s2_spec::ServiceVerb::restart,
            true,
        )
        .unwrap();
        history.record_receipt(&receipt).unwrap();
        let event = S2StreamEvent {
            seq: 1,
            timestamp_ms: 123,
            domain: "system.process.inventory".into(),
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
            engine
                .execute_str("history system.process.inventory count")
                .unwrap(),
            S2Response::ScalarCount { count: 0, .. }
        ));
        // A later sample must reuse the same verified history table.
        history.capture(&engine, PROCESSES).unwrap();
        assert!(history.processes.count().unwrap() > 0);
        assert_eq!(history.records().unwrap().len(), 3);
    }

    #[test]
    fn sqlite_history_rolls_back_samples_if_journal_append_fails() {
        let (engine, history) = fixture(4);
        history.capture(&engine, PROCESSES).unwrap();
        history
            .db
            .execute_batch("CREATE UNIQUE INDEX reject_repeat ON journal(source)")
            .unwrap();
        assert!(history.capture(&engine, PROCESSES).is_err());
        assert_eq!(history.records().unwrap().len(), 1);
        assert_eq!(history.processes.count().unwrap(), 1);
    }

    #[test]
    fn sqlite_history_reopens_and_rejects_schema_drift() {
        let path = crate::test_support::unique_path("history.db");
        let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
        let store = History::open(&path, 4).unwrap();
        store.capture(&engine, PROCESSES).unwrap();
        store.capture(&engine, PROCESSES).unwrap();
        store
            .record_snapshot(&crate::capture_host_snapshot(engine.adapter().as_ref()).unwrap())
            .unwrap();
        drop(store);
        let reader = History::connect(&path, None).unwrap();
        assert_eq!(reader.records().unwrap().len(), 3);
        assert!(reader.capture(&engine, PROCESSES).is_err());
        drop(reader);
        let store = History::open(&path, 2).unwrap();
        assert_eq!(store.records().unwrap().len(), 2);
        assert_eq!(store.processes.count().unwrap(), 1);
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
        let (engine, history) = fixture(256);
        for domain in [
            ResourcePath::SERVICE_INVENTORY,
            ResourcePath::DEVICE_INVENTORY,
            ResourcePath::NETWORK_SOCKET_INVENTORY,
            ResourcePath::STORAGE_VOLUME_INVENTORY,
            ResourcePath::COMPUTE_MEMORY_INVENTORY,
            ResourcePath::METRIC_INVENTORY,
        ] {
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
        let rows = get(&lan, "history system.process.inventory select id,exe_path");
        assert_eq!(
            rows,
            get(&lan, "system.process.inventory select id,exe_path")
        );
        assert_eq!(rows[0]["exe_path"], "[redacted]");
        assert_ne!(
            rows,
            get(
                &engine,
                "history system.process.inventory select id,exe_path"
            )
        );
        assert!(
            lan.execute_str("history system.process.inventory where exe_path = probe")
                .is_err()
        );
        assert!(
            lan.execute_str("history system.process.inventory orderby exe_path")
                .is_err()
        );
        assert!(history.capture(&lan, PROCESSES).is_err());
        assert!(
            engine
                .for_caller(TrustRing::Off, true)
                .execute_str("history system.process.inventory count")
                .is_err()
        );
    }
}
