use super::*;

fn service_transition(old: ServiceStatus, new: ServiceStatus) -> &'static str {
    use ServiceStatus::*;
    match (old, new) {
        (down | starting, up) => "started",
        (up | stopping | paused, down) => "stopped",
        _ => "changed",
    }
}

#[test]
fn service_events_require_terminal_evidence() {
    use ServiceStatus::*;
    assert_eq!(service_transition(up, stopping), "changed");
    assert_eq!(service_transition(stopping, down), "stopped");
    assert_eq!(service_transition(up, paused), "changed");
    assert_eq!(service_transition(paused, up), "changed");
    assert_eq!(service_transition(starting, up), "started");
    assert_eq!(service_transition(up, down), "stopped");
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MonitorSnap {
    name: String,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    refresh_hz: u32,
    scale_bits: u64,
    primary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ServiceSnap {
    display_name: String,
    status: ServiceStatus,
    start_mode: ServiceStartMode,
    pid: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DeviceSnap {
    name: String,
    class: DeviceClass,
    binding: BindingState,
    problem_code: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SocketSnap {
    protocol: SocketProto,
    local_addr: String,
    port: u64,
    state: SocketState,
    process_name: String,
    pid: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AudioDeviceSnap {
    name: String,
    direction: AudioDirection,
    is_default: bool,
    connected: bool,
    volume_milli: i64,
    muted: bool,
}

#[derive(Clone, Debug, Default)]
struct SystemEventsBaseline {
    monitors: Option<Vec<(String, MonitorSnap)>>,
    services: Option<Vec<(String, ServiceSnap)>>,
    devices: Option<Vec<(String, DeviceSnap)>>,
    sockets: Option<Vec<(String, SocketSnap)>>,
    audio_devices: Option<Vec<(String, AudioDeviceSnap)>>,
}

fn capture_system_events_baseline(
    adapter: &dyn SystemAdapter,
    include_audio: bool,
) -> SystemEventsBaseline {
    let monitors = adapter.namespace_display_monitors().ok().map(|rows| {
        rows.into_iter()
            .map(|m| {
                (
                    m.id,
                    MonitorSnap {
                        name: m.name,
                        width: m.width,
                        height: m.height,
                        x: m.x,
                        y: m.y,
                        refresh_hz: m.refresh_hz,
                        scale_bits: m.scale.to_bits(),
                        primary: m.primary,
                    },
                )
            })
            .collect()
    });

    let services = adapter.services(None).ok().map(|rows| {
        rows.into_iter()
            .map(|s| {
                (
                    s.id,
                    ServiceSnap {
                        display_name: s.display_name,
                        status: s.status,
                        start_mode: s.start_mode,
                        pid: s.pid,
                    },
                )
            })
            .collect()
    });

    let devices = adapter.devices().ok().map(|(rows, _)| {
        rows.into_iter()
            .map(|d| {
                (
                    d.id,
                    DeviceSnap {
                        name: d.name,
                        class: d.class,
                        binding: d.binding,
                        problem_code: d.problem_code,
                    },
                )
            })
            .collect()
    });

    let sockets = adapter.sockets().ok().map(|rows| {
        rows.into_iter()
            .map(|s| {
                (
                    s.id,
                    SocketSnap {
                        protocol: s.protocol,
                        local_addr: s.local_addr,
                        port: s.port,
                        state: s.state,
                        process_name: s.process_name,
                        pid: s.pid,
                    },
                )
            })
            .collect()
    });

    let audio_devices = if include_audio {
        adapter.namespace_audio_devices().ok().map(|rows| {
            rows.into_iter()
                .map(|a| {
                    (
                        a.id,
                        AudioDeviceSnap {
                            name: a.name,
                            direction: a.direction,
                            is_default: a.is_default,
                            connected: a.connected,
                            volume_milli: (a.volume * 1000.0).round() as i64,
                            muted: a.muted,
                        },
                    )
                })
                .collect()
        })
    } else {
        None
    };

    SystemEventsBaseline {
        monitors,
        services,
        devices,
        sockets,
        audio_devices,
    }
}

// Missing probes leave their category untouched. An empty, successful probe is a real removal.
struct EventViews {
    monitors: (SnapshotIdentity, KeyedView<String, MonitorSnap>),
    services: (SnapshotIdentity, KeyedView<String, ServiceSnap>),
    devices: (SnapshotIdentity, KeyedView<String, DeviceSnap>),
    sockets: (SnapshotIdentity, KeyedView<String, SocketSnap>),
    audio_devices: (SnapshotIdentity, KeyedView<String, AudioDeviceSnap>),
}

impl EventViews {
    fn new() -> Self {
        Self {
            monitors: (SnapshotIdentity::new(0, 0), KeyedView::new(MAX_WATCH_ROWS)),
            services: (SnapshotIdentity::new(0, 0), KeyedView::new(MAX_WATCH_ROWS)),
            devices: (SnapshotIdentity::new(0, 0), KeyedView::new(MAX_WATCH_ROWS)),
            sockets: (SnapshotIdentity::new(0, 0), KeyedView::new(MAX_WATCH_ROWS)),
            audio_devices: (SnapshotIdentity::new(0, 0), KeyedView::new(MAX_WATCH_ROWS)),
        }
    }

    fn reconcile(
        &mut self,
        next: SystemEventsBaseline,
        ts_ms: u64,
        id_counter: &mut u64,
    ) -> Result<Vec<SystemEventRecord>, S2Error> {
        let mut events = Vec::new();
        macro_rules! changes {
            ($field:ident,$category:literal,$source:literal,$describe:expr) => {
                if let Some(rows) = next.$field
                    && let Some(KeyedChange::Batch(batch)) = self
                        .$field
                        .1
                        .refresh(self.$field.0.assert_complete(rows, None))
                        .map_err(|e| query_error($category, e))?
                {
                    for delta in batch {
                        let (target, old, new) = match delta {
                            Delta::Entered((k, v)) => (k, None, Some(v)),
                            Delta::Exited((k, v)) => (k, Some(v), None),
                            Delta::Modified {
                                before: (_, old),
                                after: (k, new),
                            } => (k, Some(old), Some(new)),
                        };
                        let (event, detail) = ($describe)(old, new);
                        *id_counter += 1;
                        events.push(SystemEventRecord {
                            id: format!("ev-{ts_ms}-{}", *id_counter),
                            ts_ms,
                            category: $category.into(),
                            source: concat!("reconcile/", $source).into(),
                            target,
                            event: event.into(),
                            detail,
                        });
                    }
                }
            };
        }
        changes!(
            monitors,
            "display.monitor",
            "display.inventory",
            |old: Option<MonitorSnap>, new: Option<MonitorSnap>| match (old, new) {
                (None, Some(m)) => (
                    "connect",
                    format!("{} ({}x{}@{}Hz)", m.name, m.width, m.height, m.refresh_hz)
                ),
                (Some(_), Some(m)) => (
                    "changed",
                    format!(
                        "{} ({}x{}@{}Hz, primary={})",
                        m.name, m.width, m.height, m.refresh_hz, m.primary
                    )
                ),
                (Some(m), None) => ("disconnect", format!("{} disconnected", m.name)),
                _ => unreachable!(),
            }
        );
        changes!(services, "service", "services", |old: Option<
            ServiceSnap,
        >,
                                                   new: Option<
            ServiceSnap,
        >| match (old, new) {
            (None, Some(s)) => ("added", format!("{} ({:?})", s.display_name, s.status)),
            (Some(s), None) => ("removed", format!("{} removed", s.display_name)),
            (Some(o), Some(s)) if o.status != s.status => {
                let event = service_transition(o.status, s.status);
                (
                    event,
                    format!(
                        "{} {event} ({:?} -> {:?})",
                        s.display_name, o.status, s.status
                    ),
                )
            }
            (Some(_), Some(s)) => (
                "changed",
                format!(
                    "{} changed (status={:?}, start_mode={:?}, pid={:?})",
                    s.display_name, s.status, s.start_mode, s.pid
                )
            ),
            _ => unreachable!(),
        });
        changes!(
            devices,
            "device",
            "devices",
            |old: Option<DeviceSnap>, new: Option<DeviceSnap>| match (old, new) {
                (None, Some(d)) => ("connect", format!("{} ({:?})", d.name, d.class)),
                (Some(d), None) => ("disconnect", format!("{} disconnected", d.name)),
                (Some(_), Some(d)) => (
                    "changed",
                    format!(
                        "{} (binding={:?}, problem_code={})",
                        d.name, d.binding, d.problem_code
                    )
                ),
                _ => unreachable!(),
            }
        );
        changes!(
            sockets,
            "socket",
            "sockets",
            |old: Option<SocketSnap>, new: Option<SocketSnap>| match (old, new) {
                (None, Some(s)) => (
                    "added",
                    format!(
                        "{:?} {}:{} ({})",
                        s.protocol, s.local_addr, s.port, s.process_name
                    )
                ),
                (Some(s), None) => (
                    "removed",
                    format!(
                        "{:?} {}:{} ({}) closed",
                        s.protocol, s.local_addr, s.port, s.process_name
                    )
                ),
                (Some(_), Some(s)) => (
                    "changed",
                    format!(
                        "{:?} {}:{} ({}, state={:?})",
                        s.protocol, s.local_addr, s.port, s.process_name, s.state
                    )
                ),
                _ => unreachable!(),
            }
        );
        changes!(
            audio_devices,
            "audio.inventory",
            "audio.inventory",
            |old: Option<AudioDeviceSnap>, new: Option<AudioDeviceSnap>| match (old, new) {
                (None, Some(a)) => (
                    if a.connected { "connect" } else { "changed" },
                    format!("{} ({:?})", a.name, a.direction)
                ),
                (Some(a), None) => ("disconnect", format!("{} disconnected", a.name)),
                (Some(o), Some(a)) if !o.connected && a.connected => (
                    "connect",
                    format!("{} ({:?}) connected", a.name, a.direction)
                ),
                (Some(o), Some(a)) if o.connected && !a.connected => (
                    "disconnect",
                    format!("{} ({:?}) disconnected", a.name, a.direction)
                ),
                (Some(o), Some(a)) if !o.is_default && a.is_default => (
                    "default_changed",
                    format!("{} set as default {:?}", a.name, a.direction)
                ),
                (Some(_), Some(a)) => (
                    "changed",
                    format!(
                        "{} (volume={:.2}, muted={})",
                        a.name,
                        a.volume_milli as f64 / 1000.0,
                        a.muted
                    )
                ),
                _ => unreachable!(),
            }
        );
        Ok(events)
    }
}

/// Multiplex native arrivals and reconciled OS transitions per cadence.
/// Each arrival is a fresh insert, even when two projections are identical.
pub fn stream_system_events(engine: Arc<S2Engine>, spec: WatchSpec) -> WatchStream {
    let revision = engine.policy_revision();
    let owner = engine.policy_revision.clone();
    crate::watch::until_replaced(
        owner,
        revision,
        stream_system_events_authorized(engine, spec),
    )
}

fn stream_system_events_authorized(engine: Arc<S2Engine>, spec: WatchSpec) -> WatchStream {
    let start = || {
        engine.check_policy(
            "system.events",
            s2_spec::PolicyVerb::Stream,
            engine.caller_ring,
            engine.caller_read_only,
        )?;
        let selection = Selection::with_permit(
            &spec.wire_query,
            s2_spec::permits::permit_for_authorized_source(engine.caller_ring),
        )?;
        let adapter = engine.adapter().clone();
        let interval = spec.interval.max(Duration::from_millis(250));
        subscribe(
            &engine.watch_hubs.events,
            "system.events",
            &spec,
            selection,
            move |weak| {
                let rx = adapter.subscribe_system_events();
                system_pump(weak, adapter, rx, interval)
            },
        )
    };
    start().unwrap_or_else(watch_error)
}

async fn system_pump(
    weak: WeakGroup<SystemEventRecord>,
    adapter: Arc<dyn SystemAdapter>,
    mut rx: Option<broadcast::Receiver<SystemEventRecord>>,
    interval: Duration,
) -> Result<(), S2Error> {
    let mut views = EventViews::new();
    let mut counter = 0;
    let mut timer = tokio::time::interval(interval);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut initial = true;
    loop {
        let arrivals = tokio::select! {
            incoming=async {match &mut rx{
                Some(r)=>r.recv().await,
                None=>std::future::pending().await,
            }},if !initial=>match incoming{
                Ok(rec)=>vec![rec],
                Err(broadcast::error::RecvError::Closed)=>{rx=None;continue}
                Err(broadcast::error::RecvError::Lagged(_))=>{
                    // Keep the receiver at its oldest retained arrival, but never
                    // derive topology changes across the missing history.
                    views=EventViews::new();
                    timer.reset_immediately();
                    continue
                }
            },
            _=timer.tick()=>{
                let source=adapter.clone();
                let audio=rx.is_none();
                let base=tokio::task::spawn_blocking(move||capture_system_events_baseline(source.as_ref(),audio)).await.map_err(|e|S2Error::Adapter(e.to_string()))?;
                views.reconcile(base,now_epoch_ms(),&mut counter)?
            }
        };
        let Some(group) = weak.upgrade() else {
            return Ok(());
        };
        let mut g = group.lock().unwrap();
        if initial {
            initial = false;
            let ts = now_epoch_ms();
            counter += 1;
            g.baseline(vec![SystemEventRecord{
                id:format!("ev-{ts}-{counter}"),ts_ms:ts,category:"system".into(),event:"ready".into(),target:"system.events".into(),
                detail:"Monitoring OS events (audio.inventory, display.monitor, appearance, service, device, socket)".into(),
                source:adapter.info().adapter_id,
            }])?;
            continue;
        }
        for mut rec in arrivals {
            if rec.ts_ms == 0 {
                rec.ts_ms = now_epoch_ms();
            }
            if rec.id.is_empty() {
                counter += 1;
                rec.id = format!("ev-{}-{counter}", rec.ts_ms);
            }
            g.route(rec.ts_ms, None, Some(&rec))?;
        }
        g.flush();
    }
}

/// Starts a reactive OS-pushed event stream over a watchable Tier-0 capability namespace
/// (`system.events`, `system.audio.inventory`, `system.display.inventory`, `system.appearance`, `system.clipboard`).
///
/// Uses [`crate::adapter::DesktopAdapter::wait_namespace_event`] between ticks so OS-pushed
/// notifications wake the diff loop immediately without busy-polling, and dispatches
/// `system.events` to the multiplexed [`stream_system_events`] stream.
pub fn stream_namespace_events(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    let revision = engine.policy_revision();
    let owner = engine.policy_revision.clone();
    crate::watch::until_replaced(
        owner,
        revision,
        stream_namespace_events_authorized(engine, spec),
    )
}

fn stream_namespace_events_authorized(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    let Some(target) = spec.namespace.clone() else {
        return Box::pin(stream::once(async {
            Err(S2Error::Parse {
                message: "missing namespace target in watch specification".into(),
                hint: "Try `s2 watch events`, `s2 watch audio.inventory`, `s2 watch display.inventory`, `s2 watch appearance`, or `s2 watch clipboard`.".into(),
            })
        }));
    };

    if target.canonical == crate::transitions::DOMAIN {
        return crate::transitions::subscribe(
            engine.clone(),
            spec,
            engine.caller_ring,
            engine.caller_read_only,
        );
    }
    if target.canonical == "system.events" {
        return stream_system_events(engine, spec);
    }

    inventory_stream(
        engine.clone(),
        spec,
        engine.caller_ring,
        engine.caller_read_only,
    )
}
