use super::*;
// The event envelope always carries the authorized key, even for a narrow row projection.
fn keyed_request(
    schema: &'static linqr::entity::Schema,
    query: &WireQuery,
) -> Result<(WireQuery, &'static str, bool), S2Error> {
    let [id] = schema.key else {
        return Err(query_error(
            schema.entity,
            "A single declared row key is required",
        ));
    };
    let [key] = schema.col(*id).path.as_slice() else {
        return Err(query_error(schema.entity, "Expected a flat row key"));
    };
    let mut request = query.clone();
    let mut hidden = false;
    if let Some(fields) = request.select.as_mut()
        && !fields.iter().any(|f| f == key)
    {
        fields.push((*key).into());
        hidden = true;
    }
    Ok((request, key, hidden))
}

fn split_row(mut value: Value, key: &str, hidden: bool) -> Result<(String, Value), S2Error> {
    let id = match value.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return Err(query_error(key, "Missing or invalid row identity")),
    };
    if hidden && let Some(row) = value.as_object_mut() {
        row.remove(key);
    }
    Ok((id, value))
}

type OrderedRows<T> = Box<dyn Fn(&[T]) -> Result<Rows, S2Error> + Send + Sync>;

pub(crate) struct Selection<T: Queryable> {
    ordered: Option<OrderedRows<T>>,
    plan: Plan<T>,
}

enum Plan<T: Queryable> {
    Keyed {
        selection: Box<KeyedSelection<T>>,
        key: &'static str,
        hidden: bool,
    },
    Table(Permit<'static, T>),
}

impl<T: Queryable> Selection<T> {
    pub(crate) fn new(query: &WireQuery) -> Result<Self, S2Error> {
        Self::with_permit(
            query,
            permit_for_ring(
                CanonicalDomain::Capabilities,
                TrustRing::Local,
                &CapabilityPolicy::default(),
            ),
        )
    }
    pub(super) fn with_permit(
        query: &WireQuery,
        permit: Permit<'static, T>,
    ) -> Result<Self, S2Error> {
        let (mut request, key, hidden) = keyed_request(T::schema(), query)?;
        let order = std::mem::take(&mut request.order_by);
        let plan = permit
            .answers(AllOrError {
                max_rows: MAX_WATCH_ROWS,
            })
            .compile(&request)
            .map_err(|e| query_error(T::NAME, e))?;

        let ordered = if order.is_empty() {
            None
        } else {
            request.order_by = order;
            Some(Self::ordered(&permit, &request, move |v| {
                split_row(v, key, hidden)
            })?)
        };
        Ok(Self {
            plan: Plan::Keyed {
                selection: Box::new(plan),
                key,
                hidden,
            },
            ordered,
        })
    }

    fn ordered(
        permit: &Permit<'static, T>,
        request: &WireQuery,
        split: impl Fn(Value) -> Result<(String, Value), S2Error> + Send + Sync + 'static,
    ) -> Result<OrderedRows<T>, S2Error> {
        let limits = WireLimits {
            default_take: MAX_WATCH_ROWS + 1,
            max_take: MAX_WATCH_ROWS + 1,
        };
        let plan = permit
            .answers(limits)
            .compile(request)
            .map_err(|e| query_error(T::NAME, e))?;
        Ok(Box::new(move |rows: &[T]| {
            let WireResponse::Rows(rows) = rows.ask(&plan).map_err(|e| query_error(T::NAME, e))?
            else {
                return Err(query_error(T::NAME, "Expected inventory rows"));
            };
            if rows.len() > MAX_WATCH_ROWS {
                return Err(query_error(T::NAME, "Watch snapshot exceeds the row limit"));
            }
            rows.into_iter().map(&split).collect()
        }))
    }

    // A table without a declared schema key needs an observation identity supplied
    // by the source. Keep it inside the permitted projection, even if hidden later.
    fn table(
        query: &WireQuery,
        permit: Permit<'static, T>,
        keys: &'static [&'static str],
    ) -> Result<Self, S2Error> {
        let mut predicate = query.clone();
        predicate.select = None;
        predicate.order_by.clear();
        permit
            .compile(&predicate)
            .map_err(|e| query_error(T::NAME, e))?;
        let mut request = query.clone();
        let mut hidden = Vec::new();
        if let Some(fields) = &mut request.select {
            for &k in keys {
                if !fields.iter().any(|f| f == k) {
                    fields.push(k.into());
                    hidden.push(k);
                }
            }
        }
        let read = Self::ordered(&permit, &request, move |mut v| {
            let id = match keys {
                [] => T::NAME.to_owned(),
                [k] => return split_row(v, k, !hidden.is_empty()),
                _ => Value::Array(keys.iter().map(|&k| v[k].clone()).collect()).to_string(),
            };
            if let Some(obj) = v.as_object_mut() {
                for &f in &hidden {
                    obj.remove(f);
                }
            }
            Ok((id, v))
        })?;
        Ok(Self {
            ordered: Some(read),
            plan: Plan::Table(permit),
        })
    }

    fn subscribe(&self, router: &mut Router<T>) -> Result<SubId, S2Error> {
        match &self.plan {
            Plan::Keyed { selection, .. } => selection
                .subscribe(router)
                .map_err(|e| query_error(T::NAME, e)),
            // This is routing interest only. Reapply the compiled question on every edit.
            Plan::Table(permit) => router
                .subscribe_permitted(permit, &linqr::prelude::Rule::empty())
                .map_err(|e| query_error(T::NAME, e)),
        }
    }

    fn snapshot(&self, rows: &[T]) -> Result<Rows, S2Error> {
        if let Some(order) = &self.ordered {
            return order(rows);
        }
        let Plan::Keyed {
            selection,
            key,
            hidden,
        } = &self.plan
        else {
            unreachable!()
        };
        rows.ask(selection.as_ref())
            .map_err(|e| query_error(T::NAME, e))?
            .into_iter()
            .map(|(_, v)| split_row(v, key, *hidden))
            .collect()
    }
    pub(crate) fn event(&self, row: &T) -> Result<Option<(String, Value)>, S2Error> {
        match &self.plan {
            Plan::Keyed {
                selection,
                key,
                hidden,
            } => selection
                .present(row)
                .map_err(|e| query_error(T::NAME, e))?
                .map(|(_, v)| split_row(v, key, *hidden))
                .transpose(),
            Plan::Table(_) => Ok(self.snapshot(std::slice::from_ref(row))?.pop()),
        }
    }
}

type ReadSnapshot = Arc<dyn Fn() -> Result<Rows, S2Error> + Send + Sync>;

fn inventory_reader<T: Queryable>(
    permit: Permit<'static, T>,
    query: &WireQuery,
    read: impl Fn() -> Result<Vec<T>, S2Error> + Send + Sync + 'static,
) -> Result<ReadSnapshot, S2Error> {
    let selection = Selection::<T>::with_permit(query, permit)?;
    Ok(Arc::new(move || selection.snapshot(&read()?)))
}

enum Prepared {
    Shared(WatchStream),
    Private(ReadSnapshot),
}

fn prepare_inventory(
    engine: Arc<S2Engine>,
    spec: &WatchSpec,
    ring: TrustRing,
    read_only: bool,
) -> Result<Prepared, S2Error> {
    let policy = engine.policy();
    let domain = if spec.namespace.is_some() {
        CanonicalDomain::Capabilities
    } else {
        spec.domain
    };
    if spec.namespace.is_none() && domain != CanonicalDomain::Capabilities {
        let target = format!("system.telemetry.{}", domain.name());
        for verb in [s2_spec::PolicyVerb::Read, s2_spec::PolicyVerb::Stream] {
            policy
                .check(&target, verb, ring, read_only)
                .map_err(|d| S2Error::PolicyDenied(Box::new(d)))?;
        }
    }
    let q = &spec.wire_query;
    let point = spec.point_key.clone();
    let adapter = engine.adapter().clone();
    let matches = move |id: &str| point.as_ref().is_none_or(|k| id.eq_ignore_ascii_case(k));
    let point = spec.point_key.clone();
    macro_rules! inventory {
        ($ty:ty,$read:expr,$test:expr) => {{
            inventory_reader::<$ty>(permit_for_ring(domain, ring, &policy), q, move || {
                let mut rows: Vec<$ty> = $read;
                rows.retain($test);
                Ok(rows)
            })
            .map(Prepared::Private)
        }};
    }
    use s2_spec::*;
    if let Some(target) = spec.namespace.clone() {
        let name = target.fetch_canonical();
        let provider = manifest::lookup(name).map_or(name, |node| node.provider);
        for source in [target.policy_namespace(), name, provider] {
            for verb in [PolicyVerb::Read, PolicyVerb::Stream] {
                engine.check_policy(source, verb, ring, read_only)?;
            }
        }

        let owner = engine.clone();
        let interval = spec.interval.max(Duration::from_millis(10));
        let stream_name = match target.canonical.as_str() {
            "system.clipboard" => Some("system.clipboard"),
            "system.packages.updates" => Some("system.packages.updates"),
            _ => target.codec_entity(),
        };
        macro_rules! shared_inventory_reader {
            ($hub:ident, $read:expr, $key:expr $(, $fields:expr)?) => {{
                let permit = permit_for_ring(domain, ring, &policy);
                let selection = shared_inventory_reader!(@plan permit $(, $fields)?);
                let source = stream_name.ok_or_else(|| query_error(name, "Missing watch schema"))?;
                let wait = Some((adapter.clone(), Some(target.event_bus_namespace().to_owned())));
                subscribe(&owner.watch_hubs.$hub, source, spec, selection, move |weak| {
                    sample(weak, interval, move || Ok($read), $key, wait)
                }).map(Prepared::Shared)
            }};
            (@plan $permit:ident) => { Selection::with_permit(q, $permit)? };
            (@plan $permit:ident, $fields:expr) => { Selection::table(q, $permit, $fields)? };
        }
        macro_rules! table {
            ($hub:ident, $read:expr, $field:ident) => {
                shared_inventory_reader!($hub, $read, |r| r.$field.clone(), &[stringify!($field)])
            };
            ($hub:ident, $read:expr, $($field:ident),+) => {
                shared_inventory_reader!($hub, $read, |r| serde_json::json!([$(&r.$field),+]).to_string(),
                    &[$(stringify!($field)),+])
            };
        }
        return match name {
            "system.conditions" => shared_inventory_reader!(
                conditions,
                crate::conditions::observe(adapter.as_ref()),
                |r| r.id.clone()
            ),
            "system.clipboard.mime" => {
                shared_inventory_reader!(clipboard, adapter.namespace_clipboard_mimes()?, |r| r
                    .mime
                    .clone())
            }
            "system.display.monitors" => {
                shared_inventory_reader!(monitors, adapter.namespace_display_monitors()?, |r| r
                    .id
                    .clone())
            }
            "system.console.vts" => {
                shared_inventory_reader!(consoles, adapter.namespace_console_vts()?, |r| r
                    .id
                    .clone())
            }
            "system.audio.devices" => shared_inventory_reader!(
                audio,
                engine.audio_inventory(target.fetch_canonical())?,
                |r| r.id.clone()
            ),
            "system.audio.devices.playback" => shared_inventory_reader!(
                playback,
                engine.audio_inventory(target.fetch_canonical())?,
                |r| r.id.clone()
            ),
            "system.audio.devices.recording" => shared_inventory_reader!(
                recording,
                engine.audio_inventory(target.fetch_canonical())?,
                |r| r.id.clone()
            ),
            "system.packages" => {
                shared_inventory_reader!(packages, adapter.namespace_packages()?, |r| r.id.clone())
            }
            "system.packages.updates" => {
                shared_inventory_reader!(updates, adapter.namespace_package_updates()?, |r| r
                    .id
                    .clone())
            }
            "system.packages.suggestions" => {
                shared_inventory_reader!(suggestions, adapter.package_suggestions()?, |r| r
                    .id
                    .clone())
            }
            "system.power.batteries" => shared_inventory_reader!(
                batteries,
                adapter
                    .batteries()
                    .ok_or_else(|| S2Error::CapabilityUnavailable {
                        namespace: "system.power.batteries".into(),
                        host: adapter.info().adapter_id,
                        reason: "System battery inventory is unavailable.".into(),
                        siblings: vec!["system.power.telemetry".into()]
                    })?,
                |r| r.id.clone()
            ),
            "system.power.telemetry" => table!(telemetry, adapter.power_telemetry()?, backend),
            "system.power.thermal" => table!(
                thermal,
                adapter.thermal_readings(),
                backend,
                component,
                sensor
            ),
            "system.power.coverage" => table!(
                coverage,
                crate::readiness::coverage(adapter.as_ref())?,
                os,
                capability
            ),
            "system.power.inhibitors" => table!(
                inhibitors,
                adapter.power_inhibitors()?,
                scope,
                effect,
                holder,
                source
            ),
            "system.power.readiness" => shared_inventory_reader!(
                readiness,
                vec![crate::readiness::observe(adapter.as_ref())?],
                |_| PowerReadiness::NAME.into(),
                &[]
            ),
            "system.power.history" => table!(
                history,
                adapter.power_history()?,
                event,
                at_utc,
                evidence,
                source
            ),
            "system.diagnostics" => table!(
                diagnostics,
                adapter.diagnostics()?,
                category,
                device,
                metric,
                source
            ),
            "system.session.inventory" => {
                shared_inventory_reader!(sessions, adapter.session_overview()?.sessions, |r| r
                    .id
                    .clone())
            }
            "system.package.manager.inventory" => {
                table!(managers, adapter.package_managers()?, name)
            }
            "system.power.wake_on_lan.inventory" => {
                table!(nics, adapter.power_status()?.wol_nics, interface)
            }
            "system.power.wake_on_lan.cache" => table!(cache, engine.wol_cache().list(), hostname),
            "system.appearance" | "system.update" => {
                let query = q.clone();
                Ok(Prepared::Private(Arc::new(move || {
                    fetch_namespace_watch_tick(&engine, &target, &query)
                })))
            }
            _ => Err(query_error(name, "Unsupported watch namespace")),
        };
    }
    match spec.domain {
        CanonicalDomain::Lan => {
            inventory!(MachineCard, engine.fleet().discover_cards()?, |r| matches(
                &r.id
            ))
        }
        CanonicalDomain::Memory => {
            inventory!(MemoryPool, adapter.memory_pools()?, |r| matches(&r.id))
        }
        CanonicalDomain::Storage => {
            inventory!(StorageVolume, adapter.storage_volumes()?, |r| matches(
                &r.id
            ) || point
                .as_ref()
                .is_some_and(|k| r
                    .id
                    .eq_ignore_ascii_case(k.trim_end_matches(['\\', ':']))))
        }
        CanonicalDomain::Devices => {
            inventory!(DeviceRecord, adapter.devices()?.0, |r| matches(&r.id))
        }
        CanonicalDomain::Metrics => {
            inventory!(MetricSample, adapter.metrics()?, |r| matches(&r.id))
        }
        CanonicalDomain::Capabilities => inventory!(
            NamespaceCapabilityRow,
            engine
                .reconciled_capabilities(ring, read_only)
                .iter()
                .map(NamespaceDescriptor::to_capability_row)
                .collect(),
            |r| matches(&r.namespace)
        ),
        _ => Err(query_error(spec.domain.name(), "Domain is not watchable")),
    }
}

fn fetch_namespace_watch_tick(
    engine: &S2Engine,
    target: &NamespaceWatchTarget,
    wire_query: &WireQuery,
) -> Result<Vec<(String, Value)>, S2Error> {
    let fetch_canonical = target.fetch_canonical();
    let path = NamespacePath::parse(fetch_canonical).map_err(|message| S2Error::Parse {
        message,
        hint: "Use a canonical watchable namespace such as `system.audio.devices`, `system.display.monitors`, `system.appearance`, or `system.clipboard`.".into(),
    })?;

    // Subtree / scalar namespace (e.g. `system.appearance`): emit a single keyed object row.
    let resp = engine.execute_command(S2Command::NamespaceGet {
        path,
        mime_hint: None,
        query: None,
        details: false,
        capture_opts: None,
        output_format: None,
    })?;

    match resp {
        S2Response::NamespaceRead(report) => {
            let mut val = match report.value {
                NamespaceValue::Subtree { entries } => {
                    let mut map = serde_json::Map::with_capacity(entries.len());
                    for (k, v) in entries {
                        map.insert(k, v);
                    }
                    Value::Object(map)
                }
                other => serde_json::to_value(other).map_err(|e| {
                    S2Error::Adapter(format!(
                        "failed to serialize namespace value for `{}`: {e}",
                        target.canonical
                    ))
                })?,
            };
            if let Some(ref select_fields) = wire_query.select
                && let Some(obj) = val.as_object()
            {
                let mut projected = serde_json::Map::with_capacity(select_fields.len());
                for field in select_fields {
                    if let Some(v) = obj.get(field) {
                        projected.insert(field.clone(), v.clone());
                    }
                }
                val = Value::Object(projected);
            }
            Ok(vec![(target.canonical.clone(), val)])
        }
        other => Err(S2Error::Adapter(format!(
            "unexpected response while watching `{}`: {other:?}",
            target.canonical
        ))),
    }
}

type Batch = VecDeque<S2StreamEvent>;
type Shared<T> = Arc<Mutex<Group<T>>>;
type WeakGroup<T> = Weak<Mutex<Group<T>>>;
type Samplers<T> = Mutex<HashMap<(&'static str, Duration, Option<String>), WeakGroup<T>>>;

#[derive(Default)]
pub(crate) struct WatchHubs {
    services: Samplers<s2_spec::ServiceRecord>,
    processes: Samplers<s2_spec::ProcessRecord>,
    sockets: Samplers<s2_spec::SocketBinding>,
    events: Samplers<SystemEventRecord>,
    conditions: Samplers<s2_spec::Condition>,
    clipboard: Samplers<s2_spec::ClipboardMimeEntry>,
    monitors: Samplers<s2_spec::DisplayMonitorRecord>,
    consoles: Samplers<s2_spec::ConsoleVtRecord>,
    audio: Samplers<s2_spec::AudioDeviceRecord>,
    playback: Samplers<s2_spec::AudioDeviceRecord>,
    recording: Samplers<s2_spec::AudioDeviceRecord>,
    packages: Samplers<s2_spec::PackageRecord>,
    updates: Samplers<s2_spec::PackageRecord>,
    suggestions: Samplers<s2_spec::PackageSuggestion>,
    batteries: Samplers<s2_spec::BatteryReading>,
    telemetry: Samplers<s2_spec::PowerTelemetry>,
    thermal: Samplers<s2_spec::ThermalReading>,
    coverage: Samplers<s2_spec::PowerCoverage>,
    inhibitors: Samplers<s2_spec::PowerInhibitor>,
    readiness: Samplers<s2_spec::PowerReadiness>,
    history: Samplers<s2_spec::PowerEvent>,
    diagnostics: Samplers<s2_spec::DiagnosticReading>,
    sessions: Samplers<s2_spec::SessionEntry>,
    managers: Samplers<s2_spec::PackageManagerInfo>,
    nics: Samplers<s2_spec::WolNicInfo>,
    cache: Samplers<s2_spec::WolCacheEntry>,
}

struct Client<T: Queryable> {
    selection: Selection<T>,
    no_initial: bool,
    tx: mpsc::Sender<Result<Batch, S2Error>>,
    batch: Batch,
}

struct Group<T: Queryable> {
    domain: &'static str,
    router: Router<T>,
    clients: HashMap<SubId, Client<T>>,
    current: Option<Vec<T>>,
    task: Option<tokio::task::AbortHandle>,
    failed: bool,
}

impl<T: Queryable> Drop for Group<T> {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

struct Lease<T: Queryable> {
    group: Shared<T>,
    id: SubId,
}

impl<T: Queryable> Drop for Lease<T> {
    fn drop(&mut self) {
        let mut g = self.group.lock().unwrap();
        g.clients.remove(&self.id);
        g.router.unsubscribe(self.id);
        if g.clients.is_empty() {
            g.failed = true;
            if let Some(task) = g.task.take() {
                task.abort();
            }
        }
    }
}

fn event(
    domain: &str,
    timestamp_ms: u64,
    event: StreamEventKind,
    (key, row): (String, Value),
) -> S2StreamEvent {
    S2StreamEvent {
        seq: 0,
        timestamp_ms,
        domain: domain.into(),
        event,
        key,
        row,
        changed_fields: vec![],
    }
}

impl<T: Queryable> Client<T> {
    fn initial(&mut self, domain: &str, rows: &[T]) -> Result<(), S2Error> {
        if !self.no_initial {
            let ts = now_epoch_ms();
            for pair in self.selection.snapshot(rows)? {
                self.batch
                    .push_back(event(domain, ts, StreamEventKind::snapshot, pair));
            }
        }
        Ok(())
    }

    fn change(
        &mut self,
        domain: &str,
        ts: u64,
        before: Option<&T>,
        after: Option<&T>,
    ) -> Result<(), S2Error> {
        let visible = |row: Option<&T>| row.map_or(Ok(None), |r| self.selection.event(r));
        let item = match Delta::between(visible(before)?, visible(after)?) {
            None => return Ok(()),
            Some(Delta::Entered(row)) => event(domain, ts, StreamEventKind::added, row),
            Some(Delta::Exited(row)) => event(domain, ts, StreamEventKind::removed, row),
            Some(Delta::Modified { before, after }) => {
                let mut item = event(domain, ts, StreamEventKind::changed, after);
                item.changed_fields = diff_changed_fields(&before.1, &item.row);
                item
            }
        };
        self.batch.push_back(item);
        Ok(())
    }
}

impl<T: Queryable> Group<T> {
    fn route(&mut self, ts: u64, before: Option<&T>, after: Option<&T>) -> Result<(), S2Error> {
        for (id, _) in self
            .router
            .route_cdc(before, after)
            .map_err(|e| query_error(self.domain, e))?
        {
            if let Some(c) = self.clients.get_mut(&id) {
                c.change(self.domain, ts, before, after)?;
            }
        }
        Ok(())
    }

    fn flush(&mut self) {
        self.clients.retain(|id, c| {
            if c.batch.is_empty() || c.tx.try_send(Ok(std::mem::take(&mut c.batch))).is_ok() {
                return true;
            }
            self.router.unsubscribe(*id);
            false
        });
        if self.clients.is_empty() {
            self.failed = true;
            if let Some(task) = self.task.take() {
                task.abort();
            }
        }
    }

    fn baseline(&mut self, rows: Vec<T>) -> Result<(), S2Error> {
        for c in self.clients.values_mut() {
            c.initial(self.domain, &rows)?;
        }
        self.current = Some(rows);
        self.flush();
        Ok(())
    }
}

fn subscribe<T, F, Fut>(
    hub: &Samplers<T>,
    domain: &'static str,
    spec: &WatchSpec,
    selection: Selection<T>,
    start: F,
) -> Result<WatchStream, S2Error>
where
    T: Queryable + Send + Sync + 'static,
    F: FnOnce(WeakGroup<T>) -> Fut,
    Fut: std::future::Future<Output = Result<(), S2Error>> + Send + 'static,
{
    if spec.take == Some(0) || spec.within.is_some_and(|d| d.is_zero()) {
        return Ok(Box::pin(stream::empty()));
    }
    let mut registry = hub.lock().unwrap();
    registry.retain(|_, g| g.strong_count() > 0);
    let key = (domain, spec.interval, spec.point_key.clone());
    let group = registry
        .get(&key)
        .and_then(Weak::upgrade)
        .filter(|g| !g.lock().unwrap().failed)
        .unwrap_or_else(|| {
            let group = Arc::new(Mutex::new(Group {
                domain,
                router: Router::new(),
                clients: HashMap::new(),
                current: None,
                task: None,
                failed: false,
            }));
            registry.insert(key, Arc::downgrade(&group));
            group
        });
    let mut g = group.lock().unwrap();
    let (tx, rx) = mpsc::channel(4);
    let mut client = Client {
        selection,
        no_initial: spec.no_initial,
        tx,
        batch: Batch::new(),
    };
    if let Some(rows) = &g.current {
        client.initial(domain, rows)?;
    }
    let id = client.selection.subscribe(&mut g.router)?;
    g.clients.insert(id, client);
    g.flush();
    if g.task.is_none() {
        let weak = Arc::downgrade(&group);
        let pump = start(weak.clone());
        g.task = Some(
            tokio::spawn(async move {
                let result = pump.await;
                if let Some(group) = weak.upgrade() {
                    let mut g = group.lock().unwrap();
                    g.failed = true;
                    let message = result
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "Watch source closed".into());
                    for (_, c) in g.clients.drain() {
                        let _ = c.tx.try_send(Err(query_error(domain, &message)));
                    }
                }
            })
            .abort_handle(),
        );
    }
    drop(g);
    let lease = Lease { group, id };
    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
    let take = spec.take.unwrap_or(usize::MAX);
    Ok(Box::pin(stream::try_unfold(
        (Some(lease), rx, Batch::new(), 0usize),
        move |(mut lease, mut rx, mut batch, mut seq)| async move {
            if seq >= take || deadline.is_some_and(|d| d <= tokio::time::Instant::now()) {
                return Ok(None);
            }
            if batch.is_empty() {
                let next = if let Some(end) = deadline {
                    let Ok(result) = tokio::time::timeout_at(end, rx.recv()).await else {
                        return Ok(None);
                    };
                    result
                } else {
                    rx.recv().await
                };
                batch = next.ok_or_else(|| {
                    query_error(
                        domain,
                        "Watch consumer fell behind. Reconnect for a new baseline.",
                    )
                })??;
            }
            let mut item = batch.pop_front().expect("nonempty watch batch");
            seq += 1;
            item.seq = seq as u64;
            if seq == take {
                lease.take();
            }
            Ok(Some((item, (lease, rx, batch, seq))))
        },
    )))
}

async fn sample<T: Queryable + Clone + PartialEq + Send + Sync + 'static>(
    weak: WeakGroup<T>,
    interval: Duration,
    read: impl Fn() -> Result<Vec<T>, S2Error> + Send + Sync + 'static,
    key: fn(&T) -> String,
    service: Option<(Arc<dyn PlatformAdapter>, Option<String>)>,
) -> Result<(), S2Error> {
    let read = Arc::new(read);
    let mut view = KeyedView::new(MAX_WATCH_ROWS);
    loop {
        let source = read.clone();
        let rows = tokio::task::spawn_blocking(move || source())
            .await
            .map_err(|e| S2Error::Adapter(e.to_string()))??;
        let pairs = rows.iter().map(|r| (key(r), r.clone())).collect::<Vec<_>>();
        let change = view
            .refresh(CompleteSnapshot::new(pairs))
            .map_err(|e| query_error(T::NAME, e))?;
        {
            let Some(group) = weak.upgrade() else {
                return Ok(());
            };
            let mut g = group.lock().unwrap();
            match change {
                Some(KeyedChange::Baseline(_)) => g.baseline(rows)?,
                Some(KeyedChange::Batch(batch)) => {
                    let ts = now_epoch_ms();
                    for delta in batch {
                        match delta {
                            Delta::Entered((_, new)) => g.route(ts, None, Some(&new))?,
                            Delta::Exited((_, old)) => g.route(ts, Some(&old), None)?,
                            Delta::Modified {
                                before: (_, old),
                                after: (_, new),
                            } => g.route(ts, Some(&old), Some(&new))?,
                        }
                    }
                    g.current = Some(rows);
                    g.flush();
                }
                None => {}
            }
        }
        if let Some((adapter, bus)) = service.clone() {
            // Blocking OS waits cannot be aborted by Tokio. Bound the final wait
            // without shortening the requested fallback sampling cadence.
            let end = tokio::time::Instant::now() + interval;
            loop {
                let wait = end
                    .saturating_duration_since(tokio::time::Instant::now())
                    .min(Duration::from_millis(250));
                if wait.is_zero() {
                    break;
                }
                let source = adapter.clone();
                let ns = bus.clone();
                let until = tokio::time::Instant::now() + wait;
                let notified = tokio::task::spawn_blocking(move || match ns {
                    Some(ns) => source.wait_namespace_event(&ns, wait),
                    None => source.wait_service_event(wait),
                })
                .await
                .map_err(|e| S2Error::Adapter(e.to_string()))?;
                if notified {
                    break;
                }
                tokio::time::sleep_until(until).await;
            }
        } else {
            tokio::time::sleep(interval).await;
        }
    }
}

fn shared_inventory(
    engine: &S2Engine,
    spec: &WatchSpec,
    ring: TrustRing,
    read_only: bool,
) -> Result<WatchStream, S2Error> {
    use s2_spec::*;
    let d = spec.domain;
    let policy = engine.policy();
    for verb in [PolicyVerb::Read, PolicyVerb::Stream] {
        policy
            .check(
                &format!("system.telemetry.{}", d.name()),
                verb,
                ring,
                read_only,
            )
            .map_err(|e| S2Error::PolicyDenied(Box::new(e)))?;
    }
    let adapter = engine.adapter().clone();
    let point = spec.point_key.clone();
    let interval = spec.interval.max(Duration::from_millis(10));
    macro_rules! watch {
        ($hub:ident,$read:expr,$key:expr,$wait:expr) => {{
            let selection =
                Selection::with_permit(&spec.wire_query, permit_for_ring(d, ring, &policy))?;
            let wait = $wait;
            subscribe(
                &engine.watch_hubs.$hub,
                d.name(),
                spec,
                selection,
                move |weak| sample(weak, interval, $read, $key, wait),
            )
        }};
    }
    match d {
        CanonicalDomain::Services => watch!(
            services,
            move || adapter.services(point.as_deref()),
            |r| r.id.clone(),
            Some((adapter.clone(), None))
        ),
        CanonicalDomain::Processes => watch!(
            processes,
            move || {
                let mut rows = adapter.processes()?;
                if let Some(id) = &point {
                    rows.retain(|r| id.parse().ok() == Some(r.id));
                }
                Ok(rows)
            },
            |r| r.id.to_string(),
            None
        ),
        CanonicalDomain::Sockets => watch!(
            sockets,
            move || {
                let mut rows = adapter.sockets()?;
                if let Some(id) = &point {
                    rows.retain(|r| id.eq_ignore_ascii_case(&r.id));
                }
                Ok(rows)
            },
            |r| r.id.clone(),
            None
        ),
        _ => unreachable!(),
    }
}
// A metric that leaves the permitted selection has recovered or disappeared.
// Only one start instant per visible key is needed, regardless of sample rate.
#[derive(Default)]
struct Sustained {
    since: HashMap<String, (Option<linqr::prelude::Timestamp>, Value)>,
}

impl Sustained {
    fn apply(
        &mut self,
        input: linqr_stream::TimedInput<Rows>,
        duration: Duration,
    ) -> Result<Rows, S2Error> {
        use linqr_stream::TimedInput;
        match input {
            TimedInput::Arrival { at, row } => {
                if row.len() > MAX_WATCH_ROWS {
                    return Err(query_error("metrics", "Window capacity exceeded"));
                }
                let mut next = HashMap::with_capacity(row.len());
                for (key, value) in row {
                    let since = self
                        .since
                        .remove(&key)
                        .map(|(start, _)| start)
                        .unwrap_or(Some(at));
                    next.insert(key, (since, value));
                }
                self.since = next;
                Ok(Vec::new())
            }
            TimedInput::Tick(at) => {
                let mut fired = Rows::new();
                for (key, (since, value)) in &mut self.since {
                    if since.is_some_and(|start| {
                        i128::from(at.micros()) - i128::from(start.micros())
                            >= duration.as_micros() as i128
                    }) {
                        fired.push((key.clone(), value.clone()));
                        *since = None;
                    }
                }
                fired.sort_by(|a, b| a.0.cmp(&b.0));
                Ok(fired)
            }
        }
    }
}

struct Inventory {
    sustained: Sustained,
    origin: tokio::time::Instant,
    read: ReadSnapshot,
    view: KeyedView<String, Value>,
    pending: VecDeque<S2StreamEvent>,
    seq: u64,
}

pub(crate) fn inventory_stream(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
    ring: TrustRing,
    read_only: bool,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    if spec.namespace.is_none()
        && matches!(
            spec.domain,
            CanonicalDomain::Services | CanonicalDomain::Processes | CanonicalDomain::Sockets
        )
    {
        return shared_inventory(&engine, &spec, ring, read_only).unwrap_or_else(watch_error);
    }
    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
    let domain = spec
        .namespace
        .as_ref()
        .map_or_else(|| spec.domain.name().to_owned(), |n| n.canonical.clone());
    let adapter = engine.adapter().clone();
    let read = match prepare_inventory(engine, &spec, ring, read_only) {
        Ok(Prepared::Private(r)) => r,
        Ok(Prepared::Shared(stream)) => return stream,
        Err(e) => return watch_error(e),
    };
    let state = Inventory {
        sustained: Sustained::default(),
        origin: tokio::time::Instant::now(),
        read,
        view: KeyedView::new(MAX_WATCH_ROWS),
        pending: VecDeque::new(),
        seq: 0,
    };
    let bus = spec
        .namespace
        .as_ref()
        .map(|n| n.event_bus_namespace().to_owned());
    let ordered = !spec.wire_query.order_by.is_empty();
    let interval = spec.interval.max(Duration::from_millis(10));
    let stream = stream::try_unfold(state, move |mut st| {
        let (adapter, domain, bus) = (adapter.clone(), domain.clone(), bus.clone());
        async move {
            loop {
                if spec.take.is_some_and(|max| st.seq >= max as u64) {
                    return Ok(None);
                }
                if let Some(mut item) = st.pending.pop_front() {
                    st.seq += 1;
                    item.seq = st.seq;
                    return Ok(Some((item, st)));
                }
                if st.view.has_baseline() {
                    let wait = deadline.map_or(interval, |d| {
                        interval.min(d.saturating_duration_since(tokio::time::Instant::now()))
                    });
                    if let Some(ns) = bus.clone() {
                        let adapter = adapter.clone();
                        tokio::task::spawn_blocking(move || {
                            adapter.wait_namespace_event(&ns, wait)
                        })
                        .await
                        .map_err(|e| S2Error::Adapter(e.to_string()))?;
                    } else {
                        tokio::time::sleep(wait).await;
                    }
                }
                if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
                    return Ok(None);
                }
                let read = st.read.clone();
                let rows = tokio::task::spawn_blocking(move || read())
                    .await
                    .map_err(|e| S2Error::Adapter(e.to_string()))??;
                // KeyedView returns the baseline in key order. Preserve the requested
                // presentation order only for the initial emission, after validation.
                let initial =
                    (ordered && !spec.no_initial && !st.view.has_baseline()).then(|| rows.clone());
                if let Some(Temporal::Sustained(duration)) = spec.temporal {
                    use linqr_stream::TimedInput;
                    // Validate keys, duplicate rows and capacity before advancing time.
                    st.view
                        .refresh(CompleteSnapshot::new(rows.clone()))
                        .map_err(|e| query_error(&domain, e))?;
                    let now = linqr::prelude::Timestamp::from_micros(
                        st.origin.elapsed().as_micros() as i64,
                    );
                    st.sustained
                        .apply(TimedInput::arrival(now, rows), duration)?;
                    for pair in st.sustained.apply(TimedInput::tick(now), duration)? {
                        st.pending.push_back(event(
                            &domain,
                            now_epoch_ms(),
                            StreamEventKind::changed,
                            pair,
                        ));
                    }
                    continue;
                }
                let Some(change) = st
                    .view
                    .refresh(CompleteSnapshot::new(rows))
                    .map_err(|e| query_error(&domain, e))?
                else {
                    continue;
                };
                let timestamp_ms = now_epoch_ms();
                let mut emit = |event, (key, row), changed_fields| {
                    st.pending.push_back(S2StreamEvent {
                        seq: 0,
                        timestamp_ms,
                        domain: domain.clone(),
                        event,
                        key,
                        changed_fields,
                        row,
                    })
                };
                match change {
                    KeyedChange::Baseline(rows) => {
                        if !spec.no_initial {
                            for pair in initial.unwrap_or(rows) {
                                emit(StreamEventKind::snapshot, pair, vec![]);
                            }
                        }
                    }
                    KeyedChange::Batch(batch) => {
                        for delta in batch {
                            match delta {
                                Delta::Entered(pair) => emit(StreamEventKind::added, pair, vec![]),
                                Delta::Exited(pair) => emit(StreamEventKind::removed, pair, vec![]),
                                Delta::Modified { before, after } => {
                                    let fields = diff_changed_fields(&before.1, &after.1);
                                    emit(StreamEventKind::changed, after, fields)
                                }
                            }
                        }
                    }
                }
            }
        }
    });
    Box::pin(stream::unfold(
        Box::pin(stream),
        move |mut events| async move {
            let event = if let Some(until) = deadline {
                tokio::time::timeout_at(until, events.next()).await.ok()??
            } else {
                events.next().await?
            };
            Some((event, events))
        },
    ))
}

#[path = "events.rs"]
mod events;
pub use events::{stream_namespace_events, stream_system_events};
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
