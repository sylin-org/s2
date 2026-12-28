use s2_engine::{
    S2Engine,
    mcp::{McpSafetyState, handle_mcp_jsonrpc},
};
use s2_spec::TrustRing;
use std::io::{self, BufRead, ErrorKind, Write};

/// Runtime safety options for the stdio MCP server (`s2 mcp`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct McpOptions {
    /// When `true`, blocks live mutations via `s2_exec` (allowing `--dry-run` plans)
    /// and clamps capability policy writes/runs to `Off`.
    pub read_only: bool,
}

/// Runs the MCP JSON-RPC 2.0 server over `stdin`/`stdout` using newline-delimited frames
/// with explicit [`McpOptions`].
pub fn run_mcp_stdio_with_options(engine: &S2Engine, opts: McpOptions) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let reader = stdin.lock();
    let mut writer = stdout.lock();
    run_mcp_io(engine, reader, &mut writer, opts)
}

fn run_mcp_io<R: BufRead, W: Write>(
    engine: &S2Engine,
    mut reader: R,
    writer: &mut W,
    opts: McpOptions,
) -> io::Result<()> {
    let safety = McpSafetyState {
        read_only_clamp: opts.read_only,
        effective_read_only: opts.read_only,
    };
    let mut line = String::new();
    loop {
        line.clear();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            return Ok(());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(response) = handle_mcp_jsonrpc(engine, safety, TrustRing::Local, trimmed) {
            let encoded = serde_json::to_string(&response)
                .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
            if let Err(err) = writeln!(writer, "{encoded}") {
                if err.kind() == ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(err);
            }
            if let Err(err) = writer.flush() {
                if err.kind() == ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(err);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render;
    use linqr_wire::WireQuery;
    use s2_engine::{FixtureAdapter, S2Error, S2Response};
    use serde_json::{Value, json};
    use std::io::Cursor;
    use std::sync::Arc;

    fn fixture_engine() -> S2Engine {
        S2Engine::isolated(Arc::new(FixtureAdapter))
    }

    fn call_tool(engine: &S2Engine, id: i64, name: &str, arguments: Value) -> Value {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": arguments
            }
        });
        let mut output = Vec::new();
        run_mcp_io(
            engine,
            Cursor::new(req.to_string()),
            &mut output,
            McpOptions::default(),
        )
        .unwrap();
        serde_json::from_slice(&output).unwrap()
    }

    fn extract_tool_json(resp: &Value) -> Value {
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(
            resp["result"]["isError"], false,
            "unexpected tool error: {resp}"
        );
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .expect("expected text content");
        serde_json::from_str(text).expect("expected valid JSON payload in tool content")
    }

    #[test]
    fn stdio_and_http_mcp_share_identical_tools_list_and_discover_payloads() {
        let engine = fixture_engine();
        let safety = McpSafetyState {
            read_only_clamp: true,
            effective_read_only: true,
        };
        for request in [
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                "name":"s2_discover","arguments":{"mode":"describe","resource":"system.process.inventory"}
            }}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
                "name":"s2_exec","arguments":{"resource":"playback.inventory","wire_query":{"select":["id"],"take":1}}
            }}),
        ] {
            let raw = request.to_string();
            let http = handle_mcp_jsonrpc(&engine, safety, TrustRing::Local, &raw).unwrap();
            let mut output = Vec::new();
            run_mcp_io(
                &engine,
                Cursor::new(raw),
                &mut output,
                McpOptions { read_only: true },
            )
            .unwrap();
            assert_ne!(http["result"]["isError"], true, "{http}");
            assert_eq!(serde_json::from_slice::<Value>(&output).unwrap(), http);
        }
    }

    #[test]
    fn stdio_loop_ignores_blank_lines_and_notifications_and_emits_compact_ndjson() {
        let engine = fixture_engine();
        let input = concat!(
            "\n",
            "   \n",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
            "\n"
        );
        let mut output = Vec::new();
        run_mcp_io(
            &engine,
            Cursor::new(input.as_bytes()),
            &mut output,
            McpOptions::default(),
        )
        .unwrap();

        let rendered = String::from_utf8(output).unwrap();
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(
            lines.len(),
            2,
            "expected exactly 2 response lines: {rendered}"
        );

        let first: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["id"], 1);
        assert_eq!(
            first["result"]["serverInfo"]["name"],
            "s2-semantic-substrate"
        );

        let second: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(second["id"], 2);
        assert_eq!(second["result"], json!({}));
    }

    #[test]
    fn s2_05_six_peer_synthetic_workload_demo_cli_and_mcp_parity_plus_offline_flip() {
        use s2_engine::{
            FleetProvider, WorkloadDecision, WorkloadReasonCode, WorkloadRecommendationReport,
        };
        use s2_spec::{
            AnomalyFinding, AnomalySeverity, BusFamily, CardHealth, CardMode, CardTrust,
            CoverageState, DoctorReport, FleetFailureKind, MachineCard, MemoryEvidence,
            MemoryMeasurementKind, MemoryMedium, MemoryPool, ObservationCoverage,
            RawMemoryPoolAtom, RawStorageVolumeAtom, ResourceWireQuery, SourceObservation,
            StorageVolume,
        };
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        struct SixPeerSyntheticFleet {
            peer_a_offline: Arc<AtomicBool>,
            peer_f_queries: Arc<AtomicUsize>,
            peer_d_queries: Arc<AtomicUsize>,
            mutation_attempts: Arc<AtomicUsize>,
        }

        impl SixPeerSyntheticFleet {
            fn now_ms() -> u64 {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
            }

            fn card(
                id: &str,
                trust: CardTrust,
                gpu: &str,
                vram_mb: u64,
                cores: u64,
                health: CardHealth,
            ) -> MachineCard {
                MachineCard {
                    id: id.into(),
                    address: "192.168.10.20".into(),
                    port: 7722,
                    os: "Linux".into(),
                    distro: "CachyOS".into(),
                    arch: "x86_64".into(),
                    init: "systemd".into(),
                    mode: CardMode::Ro,
                    cpu_brand: "AMD Ryzen 9".into(),
                    cpu_cores: cores,
                    cpu_threads: cores * 2,
                    dram_mb: 32 * 1024,
                    gpu: gpu.into(),
                    vram_mb,
                    storage_gb: 512,
                    storage_buses: vec!["nvme".into()],
                    caps: vec!["systemd".into(), "nvidia_smi".into()],
                    health,
                    anomalies: u64::from(health == CardHealth::Attention),
                    coverage: CoverageState::Available,
                    trust,
                    https_url: format!("https://s2.{id}.internal"),
                }
            }

            fn dram(total_gib: u64, free_gib: u64) -> MemoryPool {
                MemoryPool::from_measured(
                    RawMemoryPoolAtom {
                        id: "dram-system".into(),
                        name: "System Physical DRAM".into(),
                        medium: MemoryMedium::dram,
                        adapter: "system".into(),
                        total_mb: total_gib * 1024,
                        used_mb: (total_gib - free_gib) * 1024,
                        available_mb: free_gib * 1024,
                    },
                    MemoryEvidence {
                        measurement_kind: MemoryMeasurementKind::direct_free,
                        measurement_source: "linux:proc_meminfo".into(),
                        reported_free_mb: Some(free_gib * 1024),
                        reserved_mb: None,
                        os_budget_mb: None,
                    },
                )
            }

            fn vram(idx: usize, adapter: &str, total_gib: u64, free_gib: u64) -> MemoryPool {
                MemoryPool::from_measured(
                    RawMemoryPoolAtom {
                        id: format!("vram-gpu-{idx}"),
                        name: format!("{adapter} Dedicated VRAM"),
                        medium: MemoryMedium::vram,
                        adapter: adapter.into(),
                        total_mb: total_gib * 1024,
                        used_mb: (total_gib - free_gib) * 1024,
                        available_mb: free_gib * 1024,
                    },
                    MemoryEvidence {
                        measurement_kind: MemoryMeasurementKind::direct_free,
                        measurement_source: "linux:nvidia-smi".into(),
                        reported_free_mb: Some(free_gib * 1024),
                        reserved_mb: None,
                        os_budget_mb: None,
                    },
                )
            }

            fn storage(free_gib: u64) -> StorageVolume {
                StorageVolume::from_atom(RawStorageVolumeAtom {
                    id: "root".into(),
                    mount: "/".into(),
                    label: "root".into(),
                    filesystem: "ext4".into(),
                    bus: BusFamily::nvme,
                    removable: false,
                    readonly: false,
                    total_mb: 500 * 1024,
                    available_mb: free_gib * 1024,
                })
            }

            fn memory_response(pools: Vec<MemoryPool>) -> S2Response {
                let rows: Vec<Value> = pools
                    .into_iter()
                    .map(|p| serde_json::to_value(p).unwrap())
                    .collect();
                S2Response::QueryResult {
                    domain: "system.compute.memory.inventory".into(),
                    archetype: "pool_and_claims".into(),
                    count: rows.len(),
                    total_unfiltered: rows.len(),
                    rows,
                    details: true,
                    evidence: None,
                    applied_wire_query: WireQuery::default(),
                }
            }

            fn storage_response(vols: Vec<StorageVolume>) -> S2Response {
                let rows: Vec<Value> = vols
                    .into_iter()
                    .map(|v| serde_json::to_value(v).unwrap())
                    .collect();
                S2Response::QueryResult {
                    domain: "system.storage.volume.inventory".into(),
                    archetype: "pool_and_claims".into(),
                    count: rows.len(),
                    total_unfiltered: rows.len(),
                    rows,
                    details: true,
                    evidence: None,
                    applied_wire_query: WireQuery::default(),
                }
            }

            fn query_domain(
                &self,
                peer: &MachineCard,
                domain: &str,
            ) -> Result<S2Response, (FleetFailureKind, String)> {
                if peer.id == "peer-f" {
                    self.peer_f_queries.fetch_add(1, Ordering::SeqCst);
                }
                if peer.id == "peer-d" {
                    self.peer_d_queries.fetch_add(1, Ordering::SeqCst);
                }
                if domain.contains("service ") || domain.contains("set ") || domain.contains("run ")
                {
                    self.mutation_attempts.fetch_add(1, Ordering::SeqCst);
                }

                match peer.id.as_str() {
                    "peer-a" => {
                        if self.peer_a_offline.load(Ordering::SeqCst) {
                            return Err((
                                FleetFailureKind::Timeout,
                                "peer-a live refresh timed out (offline)".into(),
                            ));
                        }
                        match domain {
                            "system.compute.memory.inventory" => Ok(Self::memory_response(vec![
                                Self::dram(32, 24),
                                Self::vram(0, "RTX 4090", 24, 18),
                            ])),
                            "system.storage.volume.inventory" => {
                                Ok(Self::storage_response(vec![Self::storage(120)]))
                            }
                            "doctor" => Ok(S2Response::Doctor(DoctorReport {
                                hostname: "peer-a".into(),
                                health: CardHealth::Attention,
                                coverage: ObservationCoverage::from_sources(vec![
                                    SourceObservation::available(
                                        "audio",
                                        "pipewire",
                                        1,
                                        Self::now_ms(),
                                        None,
                                    ),
                                ]),
                                total_checks_evaluated: 1,
                                anomaly_count: 1,
                                findings: vec![AnomalyFinding {
                                    domain: "audio".into(),
                                    entity_id: "mic-0".into(),
                                    code: "AUDIO_DEVICE_MUTED".into(),
                                    severity: AnomalySeverity::advisory,
                                    summary: "Unrelated USB microphone muted".into(),
                                    inspect_cmd: "s2 audio.recording.inventory".into(),
                                }],
                            })),
                            other => Err((
                                FleetFailureKind::QueryError,
                                format!("unexpected domain `{other}`"),
                            )),
                        }
                    }
                    "peer-b" => match domain {
                        "system.compute.memory.inventory" => Ok(Self::memory_response(vec![
                            Self::dram(32, 24),
                            Self::vram(0, "RTX 4090", 24, 6),
                        ])),
                        "system.storage.volume.inventory" => {
                            Ok(Self::storage_response(vec![Self::storage(80)]))
                        }
                        other => Err((
                            FleetFailureKind::QueryError,
                            format!("unexpected domain `{other}`"),
                        )),
                    },
                    "peer-c" => match domain {
                        "system.compute.memory.inventory" => Ok(Self::memory_response(vec![
                            Self::dram(32, 24),
                            Self::vram(0, "RTX 3070 #0", 8, 8),
                            Self::vram(1, "RTX 3070 #1", 8, 8),
                        ])),
                        "system.storage.volume.inventory" => {
                            Ok(Self::storage_response(vec![Self::storage(90)]))
                        }
                        other => Err((
                            FleetFailureKind::QueryError,
                            format!("unexpected domain `{other}`"),
                        )),
                    },
                    "peer-d" => match domain {
                        "system.compute.memory.inventory" => {
                            Ok(Self::memory_response(vec![Self::dram(32, 24)]))
                        }
                        "system.storage.volume.inventory" => {
                            Ok(Self::storage_response(vec![Self::storage(200)]))
                        }
                        other => Err((
                            FleetFailureKind::QueryError,
                            format!("unexpected domain `{other}`"),
                        )),
                    },
                    "peer-e" => Err((
                        FleetFailureKind::Timeout,
                        "peer-e refresh timed out after 5s".into(),
                    )),
                    "peer-f" => Ok(Self::memory_response(vec![
                        Self::dram(32, 24),
                        Self::vram(0, "RTX 4090", 24, 22),
                    ])),
                    other => Err((
                        FleetFailureKind::Unreachable,
                        format!("unknown peer `{other}`"),
                    )),
                }
            }
        }

        impl FleetProvider for SixPeerSyntheticFleet {
            fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
                Ok(vec![
                    Self::card(
                        "peer-a",
                        CardTrust::Verified,
                        "RTX 4090",
                        24 * 1024,
                        8,
                        CardHealth::Attention,
                    ),
                    Self::card(
                        "peer-b",
                        CardTrust::Verified,
                        "RTX 4090",
                        24 * 1024,
                        8,
                        CardHealth::Ok,
                    ),
                    Self::card(
                        "peer-c",
                        CardTrust::Verified,
                        "Dual RTX 3070",
                        16 * 1024,
                        8,
                        CardHealth::Ok,
                    ),
                    Self::card("peer-d", CardTrust::Verified, "none", 0, 16, CardHealth::Ok),
                    Self::card(
                        "peer-e",
                        CardTrust::Verified,
                        "RTX 4090",
                        24 * 1024,
                        8,
                        CardHealth::Ok,
                    ),
                    Self::card(
                        "peer-f",
                        CardTrust::Ambient,
                        "RTX 4090",
                        24 * 1024,
                        16,
                        CardHealth::Ok,
                    ),
                ])
            }

            fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
                self.query_domain(peer, cmd.trim())
                    .map_err(|(_, msg)| S2Error::Adapter(msg))
            }

            fn supports_wire_query(&self) -> bool {
                true
            }

            fn remote_wire_query(
                &self,
                peer: &MachineCard,
                req: &ResourceWireQuery,
            ) -> Result<S2Response, (FleetFailureKind, String)> {
                self.query_domain(peer, req.resource.name())
            }

            fn peer_last_observed_ms(&self, peer: &MachineCard) -> Option<u64> {
                let now = Self::now_ms();
                match peer.id.as_str() {
                    "peer-e" => Some(now.saturating_sub(300_000)),
                    "peer-a" if self.peer_a_offline.load(Ordering::SeqCst) => {
                        Some(now.saturating_sub(300_000))
                    }
                    _ => Some(now.saturating_sub(2_000)),
                }
            }
        }

        let peer_a_offline = Arc::new(AtomicBool::new(false));
        let peer_f_queries = Arc::new(AtomicUsize::new(0));
        let peer_d_queries = Arc::new(AtomicUsize::new(0));
        let mutation_attempts = Arc::new(AtomicUsize::new(0));

        let fleet = Arc::new(SixPeerSyntheticFleet {
            peer_a_offline: Arc::clone(&peer_a_offline),
            peer_f_queries: Arc::clone(&peer_f_queries),
            peer_d_queries: Arc::clone(&peer_d_queries),
            mutation_attempts: Arc::clone(&mutation_attempts),
        });
        let engine = S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), fleet);

        let cmd = "fleet/all suitable inference vram=12GiB ram=16GiB";

        // 1. CLI execution path
        let cli_resp = engine.execute_str(cmd).expect("cli workload recommend ok");
        let rendered = render::render_response(&cli_resp);
        assert!(rendered.contains("WORKLOAD RECOMMENDATION (inference, target=all, read-only)"));
        assert!(rendered.contains("RECOMMENDED: peer-a"));
        assert!(rendered.contains("AUDIO_DEVICE_MUTED"));

        let cli_report: WorkloadRecommendationReport = match &cli_resp {
            S2Response::WorkloadRecommendation(r) => r.clone(),
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };

        // 2. MCP execution path (2-tool s2_exec)
        let mcp_env = call_tool(&engine, 101, "s2_exec", json!({ "cmd": cmd }));
        let mcp_val = extract_tool_json(&mcp_env);
        assert_eq!(mcp_val["kind"], "workload_recommendation");
        let mcp_resp: S2Response = serde_json::from_value(mcp_val).unwrap();
        let mcp_report: WorkloadRecommendationReport = match mcp_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };

        // Parity: exact same recommended_host, decisions, and reason_codes across all 6 peers!
        assert!(cli_report.read_only);
        assert!(mcp_report.read_only);
        assert_eq!(cli_report.recommended_host.as_deref(), Some("peer-a"));
        assert_eq!(mcp_report.recommended_host, cli_report.recommended_host);

        let extract_matrix = |r: &WorkloadRecommendationReport| {
            r.candidates
                .iter()
                .map(|c| (c.host.clone(), c.decision, c.reason_codes.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(extract_matrix(&cli_report), extract_matrix(&mcp_report));

        fn by_host<'a>(
            r: &'a WorkloadRecommendationReport,
            h: &str,
        ) -> &'a s2_engine::WorkloadCandidateEvaluation {
            r.candidates
                .iter()
                .find(|c| c.host == h)
                .unwrap_or_else(|| panic!("missing peer {h}"))
        }
        assert_eq!(
            by_host(&cli_report, "peer-a").decision,
            WorkloadDecision::Recommend
        );
        assert_eq!(
            by_host(&cli_report, "peer-a").reason_codes,
            vec![
                WorkloadReasonCode::EligibleBestCandidate,
                WorkloadReasonCode::PowerUnknown,
                WorkloadReasonCode::UnrelatedHealthWarningNoted,
            ]
        );
        assert_eq!(
            by_host(&cli_report, "peer-b").decision,
            WorkloadDecision::Busy
        );
        assert_eq!(
            by_host(&cli_report, "peer-b").reason_codes,
            vec![WorkloadReasonCode::VramCurrentlyBusy]
        );
        assert_eq!(
            by_host(&cli_report, "peer-c").decision,
            WorkloadDecision::InsufficientPerDevice
        );
        assert_eq!(
            by_host(&cli_report, "peer-c").reason_codes,
            vec![WorkloadReasonCode::InsufficientPerDeviceVram]
        );
        assert_eq!(
            by_host(&cli_report, "peer-d").decision,
            WorkloadDecision::Unsupported
        );
        assert_eq!(
            by_host(&cli_report, "peer-d").reason_codes,
            vec![WorkloadReasonCode::NoCompatibleAccelerator]
        );
        assert_eq!(
            by_host(&cli_report, "peer-e").decision,
            WorkloadDecision::Unknown
        );
        assert_eq!(
            by_host(&cli_report, "peer-e").reason_codes,
            vec![WorkloadReasonCode::EvidenceStaleRefreshTimedOut]
        );
        assert_eq!(
            by_host(&cli_report, "peer-f").decision,
            WorkloadDecision::Excluded
        );
        assert_eq!(
            by_host(&cli_report, "peer-f").reason_codes,
            vec![WorkloadReasonCode::TrustPolicyUnverified]
        );

        // Zero remote queries to unverified Peer F or GPU-absent Peer D during inference!
        assert_eq!(peer_f_queries.load(Ordering::SeqCst), 0);
        assert_eq!(peer_d_queries.load(Ordering::SeqCst), 0);
        assert_eq!(mutation_attempts.load(Ordering::SeqCst), 0);

        // 3. Flip Peer A offline -> BOTH CLI and MCP return recommended_host == None!
        peer_a_offline.store(true, Ordering::SeqCst);

        let cli_off_resp = engine.execute_str(cmd).expect("cli offline recommend ok");
        let rendered_off = render::render_response(&cli_off_resp);
        assert!(rendered_off.contains("RECOMMENDED: NONE (no eligible candidate)"));
        let cli_off_report = match cli_off_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };

        let mcp_off_env = call_tool(&engine, 102, "s2_exec", json!({ "cmd": cmd }));
        let mcp_off_resp: S2Response =
            serde_json::from_value(extract_tool_json(&mcp_off_env)).unwrap();
        let mcp_off_report = match mcp_off_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };

        assert_eq!(cli_off_report.recommended_host, None);
        assert_eq!(mcp_off_report.recommended_host, None);
        assert_eq!(
            extract_matrix(&cli_off_report),
            extract_matrix(&mcp_off_report)
        );
        assert_eq!(
            by_host(&cli_off_report, "peer-a").decision,
            WorkloadDecision::Unknown
        );
        assert_eq!(
            by_host(&cli_off_report, "peer-a").reason_codes,
            vec![WorkloadReasonCode::EvidenceStaleRefreshTimedOut]
        );
        assert_eq!(peer_f_queries.load(Ordering::SeqCst), 0);
        assert_eq!(mutation_attempts.load(Ordering::SeqCst), 0);

        // 4. Verify `encoding` and `build` profiles on the same contract!
        // Encoding with vram=4GiB: Peer A is offline, Peer B has 6 GiB free, Peer C has 8 GiB free -> Peer C wins!
        let enc_resp = engine
            .execute_str("fleet/all suitable encoding vram=4GiB ram=16GiB")
            .expect("encoding recommend ok");
        let enc_report = match enc_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };
        assert_eq!(enc_report.recommended_host.as_deref(), Some("peer-c"));
        assert_eq!(
            by_host(&enc_report, "peer-c").decision,
            WorkloadDecision::Recommend
        );
        assert_eq!(
            by_host(&enc_report, "peer-b").decision,
            WorkloadDecision::Eligible
        );
        assert_eq!(
            by_host(&enc_report, "peer-d").decision,
            WorkloadDecision::Unsupported
        );
        assert_eq!(
            by_host(&enc_report, "peer-f").decision,
            WorkloadDecision::Excluded
        );

        // Build with cores=8 ram=16GiB disk=20GiB: Peer D (no GPU, 16 cores, 200 GiB disk) wins!
        let build_resp = engine
            .execute_str("fleet/all suitable build cores=8 ram=16GiB disk=20GiB")
            .expect("build recommend ok");
        let build_report = match build_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };
        assert_eq!(build_report.recommended_host.as_deref(), Some("peer-d"));
        assert_eq!(
            by_host(&build_report, "peer-d").decision,
            WorkloadDecision::Recommend
        );
        assert_eq!(
            by_host(&build_report, "peer-f").decision,
            WorkloadDecision::Excluded
        );
        assert_eq!(peer_f_queries.load(Ordering::SeqCst), 0);
        assert!(peer_d_queries.load(Ordering::SeqCst) > 0);
        assert_eq!(mutation_attempts.load(Ordering::SeqCst), 0);
    }
}
