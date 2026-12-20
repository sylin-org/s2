use crate::adapter::S2Error;
use crate::S2Engine;
use futures_core::Stream;
use futures_util::stream;
use linqr::entity::Queryable;
use linqr_stream::Feed;
use linqr_wire::{WireError, WireExecError, WireLimits, WireQuery};
use s2_spec::{CanonicalDomain, S2StreamEvent, StreamEventKind};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const WATCH_LIMITS: WireLimits = WireLimits {
    default_take: 5_000,
    max_take: 5_000,
};

pub fn default_watch_interval() -> Duration {
    Duration::from_millis(500)
}

pub(crate) mod serde_domain {
    use super::*;

    pub fn serialize<S: Serializer>(domain: &CanonicalDomain, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_str(domain.name())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<CanonicalDomain, D::Error> {
        let raw = String::deserialize(de)?;
        CanonicalDomain::parse(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown canonical domain `{raw}`")))
    }
}

mod duration_ms {
    use super::*;

    pub fn serialize<S: Serializer>(dur: &Duration, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_u64(dur.as_millis().min(u64::MAX as u128) as u64)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Duration, D::Error> {
        let ms = u64::deserialize(de)?;
        Ok(Duration::from_millis(ms))
    }
}

mod opt_duration_ms {
    use super::*;

    pub fn serialize<S: Serializer>(dur: &Option<Duration>, ser: S) -> Result<S::Ok, S::Error> {
        match dur {
            Some(d) => ser.serialize_some(&(d.as_millis().min(u64::MAX as u128) as u64)),
            None => ser.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Option<Duration>, D::Error> {
        let ms = Option::<u64>::deserialize(de)?;
        Ok(ms.map(Duration::from_millis))
    }
}

/// Declarative reactive stream specification parsed from `s2 [this] watch <domain> ...`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WatchSpec {
    #[serde(with = "serde_domain")]
    pub domain: CanonicalDomain,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub point_key: Option<String>,
    #[serde(default)]
    pub wire_query: WireQuery,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub take: Option<usize>,
    #[serde(with = "opt_duration_ms", skip_serializing_if = "Option::is_none", default)]
    pub within: Option<Duration>,
    #[serde(with = "duration_ms", default = "default_watch_interval")]
    pub interval: Duration,
    #[serde(default)]
    pub no_initial: bool,
}

impl WatchSpec {
    pub fn new(domain: CanonicalDomain) -> Self {
        Self {
            domain,
            point_key: None,
            wire_query: WireQuery::default(),
            take: None,
            within: None,
            interval: default_watch_interval(),
            no_initial: false,
        }
    }
}

struct WatchState {
    engine: Arc<S2Engine>,
    spec: WatchSpec,
    seq: u64,
    emitted: usize,
    initialized: bool,
    prev_rows: HashMap<String, Value>,
    pending: VecDeque<S2StreamEvent>,
    deadline: Option<tokio::time::Instant>,
    done: bool,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

fn extract_row_key(row: &Value) -> String {
    match row.get("id") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn diff_changed_fields(old: &Value, new: &Value) -> Vec<String> {
    let (Some(old_obj), Some(new_obj)) = (old.as_object(), new.as_object()) else {
        return if old != new {
            vec!["value".to_owned()]
        } else {
            Vec::new()
        };
    };
    let mut changed = Vec::new();
    for (k, new_val) in new_obj {
        if old_obj.get(k) != Some(new_val) {
            changed.push(k.clone());
        }
    }
    for k in old_obj.keys() {
        if !new_obj.contains_key(k) {
            changed.push(k.clone());
        }
    }
    changed.sort();
    changed
}

fn map_wire_exec_err<E: std::fmt::Display>(domain: &str, err: WireExecError<E>) -> S2Error {
    match err {
        WireExecError::Wire(we) => {
            let hint = match &we {
                WireError::UnknownField(_) => {
                    format!("Run `s2 describe {domain}` to see all valid fields.")
                }
                _ => format!("Check filter operators and value types via `s2 describe {domain}`."),
            };
            S2Error::Query {
                domain: domain.to_owned(),
                message: we.to_string(),
                hint,
            }
        }
        WireExecError::Source(se) => S2Error::Query {
            domain: domain.to_owned(),
            message: se.to_string(),
            hint: "Live watch streams support filters and select projections (without orderby or group_by)."
                .into(),
        },
    }
}

/// Evaluates a single domain snapshot through `linqr_stream::Feed::replay` + `WireQuery`.
async fn eval_feed_snapshot<T>(
    rows: Vec<T>,
    query: &WireQuery,
    domain: &str,
) -> Result<Vec<(String, Value)>, S2Error>
where
    T: Queryable + Send + 'static,
{
    let mut effective = WireQuery {
        filter: query.filter.clone(),
        select: query.select.clone(),
        ..WireQuery::default()
    };

    let mut injected_id = false;
    if let Some(ref mut sel) = effective.select
        && !sel.iter().any(|f| f == "id")
    {
        sel.push("id".to_owned());
        injected_id = true;
    }

    let values = effective
        .execute_async(Feed::replay(rows), None, WATCH_LIMITS)
        .await
        .map_err(|e| map_wire_exec_err(domain, e))?;

    let mut keyed = Vec::with_capacity(values.len());
    for mut val in values {
        let key = extract_row_key(&val);
        if injected_id
            && let Some(obj) = val.as_object_mut()
        {
            obj.remove("id");
        }
        keyed.push((key, val));
    }
    Ok(keyed)
}

async fn fetch_and_eval_tick(
    engine: &Arc<S2Engine>,
    spec: &WatchSpec,
) -> Result<Vec<(String, Value)>, S2Error> {
    let adapter = Arc::clone(engine.adapter());
    let domain = spec.domain;
    let point_key = spec.point_key.clone();
    let domain_name = domain.name();

    match domain {
        CanonicalDomain::Lan => {
            let fleet = Arc::clone(engine.fleet());
            let rows = tokio::task::spawn_blocking(move || fleet.discover_cards())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                rows.into_iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Services => {
            let rows = tokio::task::spawn_blocking(move || adapter.services(point_key.as_deref()))
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            eval_feed_snapshot(rows, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Processes => {
            let rows = tokio::task::spawn_blocking(move || adapter.processes())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                let target_pid = k.parse::<u64>().ok();
                rows.into_iter()
                    .filter(|r| target_pid.is_some_and(|pid| r.id == pid))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Sockets => {
            let rows = tokio::task::spawn_blocking(move || adapter.sockets())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                rows.into_iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Memory => {
            let rows = tokio::task::spawn_blocking(move || adapter.memory_pools())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                rows.into_iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Storage => {
            let rows = tokio::task::spawn_blocking(move || adapter.storage_volumes())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                let norm = k.trim_end_matches(['\\', ':']);
                rows.into_iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(norm) || r.id.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Devices => {
            let (rows, _) = tokio::task::spawn_blocking(move || adapter.devices())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                rows.into_iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Metrics => {
            let rows = tokio::task::spawn_blocking(move || adapter.metrics())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                rows.into_iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::This | CanonicalDomain::Card | CanonicalDomain::Doctor => Err(S2Error::Query {
            domain: domain_name.to_owned(),
            message: format!("domain `{domain_name}` does not support reactive watch streams"),
            hint: "Watchable domains: lan, services, processes, sockets, memory, storage, devices, metrics."
                .into(),
        }),
    }
}

/// Starts a reactive stream over `spec.domain`, filtering each snapshot through `linqr_stream::Feed`
/// and diffing keyed rows across ticks to emit `snapshot`, `added`, `changed`, and `removed` events.
pub fn stream_watch(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
    let init = WatchState {
        engine,
        spec,
        seq: 0,
        emitted: 0,
        initialized: false,
        prev_rows: HashMap::new(),
        pending: VecDeque::new(),
        deadline,
        done: false,
    };

    Box::pin(stream::unfold(init, |mut st| async move {
        if st.done {
            return None;
        }
        if let Some(ev) = st.pending.pop_front() {
            return Some((Ok(ev), st));
        }

        loop {
            if st.spec.take.is_some_and(|max| st.emitted >= max) {
                return None;
            }
            if let Some(dl) = st.deadline
                && tokio::time::Instant::now() >= dl
            {
                return None;
            }

            if st.initialized {
                let mut wait_dur = st.spec.interval.max(Duration::from_millis(10));
                if let Some(dl) = st.deadline {
                    let now = tokio::time::Instant::now();
                    if now >= dl {
                        return None;
                    }
                    wait_dur = wait_dur.min(dl.saturating_duration_since(now));
                }

                if st.spec.domain == CanonicalDomain::Services {
                    let adapter = Arc::clone(st.engine.adapter());
                    let _ = tokio::task::spawn_blocking(move || adapter.wait_service_event(wait_dur))
                        .await;
                } else {
                    tokio::time::sleep(wait_dur).await;
                }

                if let Some(dl) = st.deadline
                    && tokio::time::Instant::now() >= dl
                {
                    return None;
                }
            }

            let pairs = match fetch_and_eval_tick(&st.engine, &st.spec).await {
                Ok(p) => p,
                Err(e) => {
                    st.done = true;
                    return Some((Err(e), st));
                }
            };

            let ts = now_epoch_ms();
            let domain_str = st.spec.domain.name().to_owned();
            let mut next_map = HashMap::with_capacity(pairs.len());

            if !st.initialized {
                st.initialized = true;
                for (key, row) in pairs {
                    next_map.insert(key.clone(), row.clone());
                    if st.spec.no_initial {
                        continue;
                    }
                    if st.spec.take.is_some_and(|max| st.emitted >= max) {
                        continue;
                    }
                    st.seq += 1;
                    st.emitted += 1;
                    st.pending.push_back(S2StreamEvent {
                        seq: st.seq,
                        timestamp_ms: ts,
                        domain: domain_str.clone(),
                        event: StreamEventKind::snapshot,
                        key,
                        changed_fields: Vec::new(),
                        row,
                    });
                }
                st.prev_rows = next_map;
            } else {
                for (key, row) in pairs {
                    next_map.insert(key.clone(), row.clone());
                    if st.spec.take.is_some_and(|max| st.emitted >= max) {
                        continue;
                    }
                    match st.prev_rows.get(&key) {
                        None => {
                            st.seq += 1;
                            st.emitted += 1;
                            st.pending.push_back(S2StreamEvent {
                                seq: st.seq,
                                timestamp_ms: ts,
                                domain: domain_str.clone(),
                                event: StreamEventKind::added,
                                key,
                                changed_fields: Vec::new(),
                                row,
                            });
                        }
                        Some(old_row) if old_row != &row => {
                            let changed_fields = diff_changed_fields(old_row, &row);
                            st.seq += 1;
                            st.emitted += 1;
                            st.pending.push_back(S2StreamEvent {
                                seq: st.seq,
                                timestamp_ms: ts,
                                domain: domain_str.clone(),
                                event: StreamEventKind::changed,
                                key,
                                changed_fields,
                                row,
                            });
                        }
                        Some(_) => {}
                    }
                }

                let mut removed_keys: Vec<String> = st
                    .prev_rows
                    .keys()
                    .filter(|k| !next_map.contains_key(*k))
                    .cloned()
                    .collect();
                removed_keys.sort();

                for old_key in removed_keys {
                    if st.spec.take.is_some_and(|max| st.emitted >= max) {
                        break;
                    }
                    if let Some(old_row) = st.prev_rows.remove(&old_key) {
                        st.seq += 1;
                        st.emitted += 1;
                        st.pending.push_back(S2StreamEvent {
                            seq: st.seq,
                            timestamp_ms: ts,
                            domain: domain_str.clone(),
                            event: StreamEventKind::removed,
                            key: old_key,
                            changed_fields: Vec::new(),
                            row: old_row,
                        });
                    }
                }
                st.prev_rows = next_map;
            }

            if let Some(ev) = st.pending.pop_front() {
                return Some((Ok(ev), st));
            }
        }
    }))
}
