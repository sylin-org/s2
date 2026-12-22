#![forbid(unsafe_code)]

pub mod adapter;
pub mod ask;
pub mod codec;
pub mod display;
pub mod dsp;
pub mod fmp4;
pub mod linq_parser;
pub mod operator;
pub mod pipeline;
pub mod watch;

pub use adapter::{
    AudioEncoderSession, DomainAuditResult, EncodedAudioChunk, EncodedVideoChunk, FixtureAdapter,
    FixtureFleetProvider, FleetProvider, HardwareAccel, HostAuditBundle, HostFacts,
    MediaFileOpenOptions, MediaFilePacket, MediaFileProbe, MediaFileReaderSession,
    NoopFleetProvider, PlatformAdapter, S2Error, VideoEncodeOptions, VideoEncoderSession,
    aggregate_doctor_report, assemble_machine_card, assemble_machine_card_with_policy,
    assemble_this_rollup, capture_host_snapshot, classify_s2_error_for_fleet, collect_host_audit,
    enrich_machine_card_with_koi, evaluate_doctor, evaluate_doctor_with_provenance,
    reconcile_namespace_descriptors,
};
pub use ask::{AskMatch, AskResponse, resolve_ask};
pub use codec::{
    CodecDescriptor, DecodedQuery, HotCodecCache, HotCodecStats, S2OutputFormat, WireFormat,
    codec_err_to_s2, s2_codec,
};
pub use display::{
    DisplayCaptureHub, DisplayCaptureSession, DisplayCaptureSubscription, DisplayHubKey,
    DisplayStreamPacket, EncodedDisplayImage, RawDisplayImage, ScreenPhysicsTracker,
    decode_png_rgb24, encode_base64, encode_display_with_ladder, encode_png_deflate_gray,
    encode_png_deflate_rgb, encode_png_gray, encode_png_rgb, resize_rgb_aspect, rgb_to_gray,
};
pub use dsp::{
    AudioCaptureInfo, AudioTapHub, AudioTapSubscription, BeatDetector, FFT_SIZE, RawAudioChunk,
    SpectrumProcessor, TapKey, compute_spectral_summary, fft_512_magnitudes,
    is_recoverable_audio_error, quantize_magnitudes,
};
pub use fmp4::{
    AacTrackConfig, Fmp4Muxer, Fmp4Sample, H264Nal, H264TrackConfig, aac_lc_audio_specific_config,
    align_even_dims, annex_b_to_avcc, extract_sps_pps, f32_pcm_to_i16le_bytes,
    patch_wav_header_sizes, rgb24_to_nv12, split_annex_b_nals, wav_streaming_header,
};
pub use linq_parser::{
    BatchMode, DomainQuery, HavingClause, S2Command, is_file_image_token,
    looks_like_namespace_token, namespace_collection_schema, parse_command_str,
    parse_console_watch_query_str, parse_display_watch_query_str, parse_domain_query_str,
    parse_duration, parse_namespace_watch_query_str, parse_pipeline_query_str,
    parse_spectrum_watch_query_str, parse_tokens, parse_watch_query_str, parse_workload_bool,
    parse_workload_max_age_secs, resolve_schema_column, schema_for_domain, tokenize_command_str,
    valid_fields_hint,
};
pub use operator::{
    PowerActionScheduler, UpdateJobHandle, UpdateJobManager, WolCache, default_wol_cache_path,
    send_wol_magic_packet,
};
pub use s2_spec::{
    PeerWorkloadEvidence, WorkloadCandidateEvaluation, WorkloadDecision, WorkloadProfile,
    WorkloadReasonCode, WorkloadRecommendationReport, WorkloadSpec, parse_capacity_mb,
};
pub use pipeline::{
    ActiveTapSummary, CanonicalPipelineSource, FILE_IMAGE_POLL_INTERVAL, MediaPipelineChunk,
    MediaPipelineHub, MediaPipelineSubscription, PipelineKey, PipelineSource, PipelineSpec,
    SignalKind, SignalSet, decode_ppm_p6_bytes, decode_ppm_p6_file, default_pipeline_audio_gain,
    default_pipeline_video_interval, normalize_file_path, open_wav_media_reader, probe_wav_file,
    stream_file_image_raw, validate_pipeline_slots,
};
pub use watch::{
    ConsoleWatchTarget, DisplayWatchTarget, NamespaceWatchTarget, SpectrumWatchTarget, WatchSpec,
    default_console_watch_interval, default_display_watch_interval, default_spectrum_interval,
    default_system_events_interval, default_watch_interval, stream_audio_spectrum,
    stream_display_capture, stream_display_raw, stream_namespace_events, stream_system_events,
    stream_watch, watch_console_stream,
};

use futures_core::Stream;
use linqr::entity::{Queryable, Schema};
use linqr_wire::{
    WireError, WireExecError, WireLimits, WireQuery, WireResponse, WireSort, WireSortDir,
    WireTerminal,
};
use s2_spec::{
    AdapterInfo, AnomalyFinding, Archetype, AudioDirection, CanonicalDomain, CapabilityPolicy,
    CardHealth, CardMode, CardTrust, DEFAULT_FLEET_MAX_CONCURRENCY, DisplayCaptureOptions,
    DoctorReport, DomainDescriptor, ExplainReport, ExplainStep, FleetAggregation, FleetFailureKind,
    FleetOrderScope, FleetPeerOutcome, FleetPeerStatus, HostDiff, HostSnapshot, KoiRouteInfo,
    KoiSpaceSummary, MachineCard, MemoryPool, MutationReceipt, NamespaceAccess,
    NamespaceCapabilityRow, NamespaceDescriptor, NamespaceKind, NamespacePath, NamespaceReadReport,
    NamespaceReceipt, NamespaceSensitivity, NamespaceValue, PolicyVerb, ReceiptOutcome,
    S2StreamEvent, ServiceStatus, SetupCategory, SetupReport, SocketState, StorageVolume,
    SubstrateOverview, ThisRollup, TrustRing, VersionedWireQuery,
    can_conclusively_prune_peer_for_vram, describe_domain, describe_overview,
    evaluate_workload_recommendations, wire_filter_conclusively_requires_vram,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fs;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};

/// Generous default limits so unfiltered collection queries (`s2 services`, `s2 processes`)
/// do not silently truncate unless the caller explicitly specifies `take`.
pub const DEFAULT_WIRE_LIMITS: WireLimits = WireLimits {
    default_take: 1_000,
    max_take: 5_000,
};

/// Concise, self-teaching micro-manual (<150 tokens) for agents and humans.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelpGuide {
    pub name: String,
    pub summary: String,
    pub grammar: String,
    pub domains: Vec<String>,
    pub operators: Vec<String>,
    pub verbs: Vec<String>,
    pub combinators: Vec<String>,
    pub examples: Vec<String>,
    pub web_api: Vec<String>,
}

/// Single peer execution result inside [`S2Response::FleetResult`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FleetHostResponse {
    pub host: String,
    pub response: S2Response,
}

fn default_transport_failure_kind() -> FleetFailureKind {
    FleetFailureKind::TransportError
}

/// Single peer execution failure recorded inside [`S2Response::FleetResult`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetHostFailure {
    pub host: String,
    #[serde(default = "default_transport_failure_kind")]
    pub kind: FleetFailureKind,
    pub error: String,
}

/// Unified typed response returned by [`S2Engine`] for both CLI and Web adapters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum S2Response {
    Help(HelpGuide),
    DescribeOverview(SubstrateOverview),
    DescribeDomain(DomainDescriptor),
    DescribeNamespace(NamespaceDescriptor),
    Ask(AskResponse),
    HostRollup(ThisRollup),
    Card(MachineCard),
    Doctor(DoctorReport),
    Setup(SetupReport),
    Explain(ExplainReport),
    Snapshot {
        snapshot: HostSnapshot,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        saved_to: Option<String>,
    },
    Diff(HostDiff),
    FleetResult {
        target: String,
        #[serde(default)]
        scope: FleetOrderScope,
        queried_hosts: Vec<String>,
        skipped_hosts: Vec<String>,
        failures: Vec<FleetHostFailure>,
        results: Vec<FleetHostResponse>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        peer_outcomes: Vec<FleetPeerOutcome>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        aggregation: Option<FleetAggregation>,
    },
    WorkloadRecommendation(WorkloadRecommendationReport),
    QueryResult {
        domain: String,
        archetype: String,
        count: usize,
        total_unfiltered: usize,
        rows: Vec<Value>,
        details: bool,
        applied_wire_query: WireQuery,
    },
    ScalarCount {
        domain: String,
        count: u64,
    },
    ScalarExists {
        domain: String,
        exists: bool,
    },
    Mutation(MutationReceipt),
    NamespaceRead(NamespaceReadReport),
    NamespaceReceipt(NamespaceReceipt),
    Batch {
        mode: BatchMode,
        results: Vec<S2Response>,
    },
    WatchRequired(WatchSpec),
}

/// Ingest-agnostic S² execution engine shared by CLI and Web/HTTP/SSE adapters.
pub struct S2Engine {
    adapter: Arc<dyn PlatformAdapter>,
    fleet: Arc<dyn FleetProvider>,
    policy: Arc<RwLock<CapabilityPolicy>>,
    audio_tap_hub: Arc<AudioTapHub>,
    display_capture_hub: Arc<DisplayCaptureHub>,
    media_pipeline_hub: Arc<MediaPipelineHub>,
    wol_cache: Arc<WolCache>,
    started_at: std::time::Instant,
    started_at_ms: u64,
}

impl S2Engine {
    pub fn new(adapter: Arc<dyn PlatformAdapter>) -> Self {
        Self::with_fleet(adapter, Arc::new(NoopFleetProvider))
    }

    pub fn with_fleet(
        adapter: Arc<dyn PlatformAdapter>,
        fleet: Arc<dyn FleetProvider>,
    ) -> Self {
        Self::with_fleet_and_policy(adapter, fleet, CapabilityPolicy::default())
    }

    pub fn with_fleet_and_policy(
        adapter: Arc<dyn PlatformAdapter>,
        fleet: Arc<dyn FleetProvider>,
        policy: CapabilityPolicy,
    ) -> Self {
        let started_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Self {
            adapter,
            fleet,
            policy: Arc::new(RwLock::new(policy)),
            audio_tap_hub: Arc::new(AudioTapHub::new()),
            display_capture_hub: Arc::new(DisplayCaptureHub::new()),
            media_pipeline_hub: Arc::new(MediaPipelineHub::new()),
            wol_cache: Arc::new(WolCache::load_default()),
            started_at: std::time::Instant::now(),
            started_at_ms,
        }
    }

    /// Returns the shared persistent Wake-on-LAN host cache (`~/.s2/wol-cache.json`).
    pub fn wol_cache(&self) -> &Arc<WolCache> {
        &self.wol_cache
    }

    /// Returns runtime metadata for `system.substrate` (uptime, version, PID, supervisor, elevation).
    pub fn substrate_info(&self) -> s2_spec::SubstrateInfo {
        let info = self.adapter.info();
        let (init_supervisor, restart_supported) = self.adapter.substrate_supervisor();
        let binary_path = std::env::current_exe()
            .ok()
            .map(|p| p.display().to_string());
        s2_spec::SubstrateInfo {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            pid: std::process::id(),
            uptime_secs: self.started_at.elapsed().as_secs(),
            started_at_ms: self.started_at_ms,
            init_supervisor,
            binary_path,
            restart_supported,
            elevation: format!("{:?}", info.elevation),
            caller_user: info.caller_user,
        }
    }

    pub fn adapter(&self) -> &Arc<dyn PlatformAdapter> {
        &self.adapter
    }

    pub fn fleet(&self) -> &Arc<dyn FleetProvider> {
        &self.fleet
    }

    /// Returns a cloned snapshot of the active 4-ring [`CapabilityPolicy`].
    pub fn policy(&self) -> CapabilityPolicy {
        self.policy
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Atomically replaces the active 4-ring [`CapabilityPolicy`].
    pub fn set_policy(&self, policy: CapabilityPolicy) {
        let mut guard = self
            .policy
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = policy;
    }

    /// Evaluates `namespace` + `verb` against the active [`CapabilityPolicy`] for `caller`.
    pub fn check_policy(
        &self,
        namespace: &str,
        verb: PolicyVerb,
        caller: TrustRing,
        read_only_clamp: bool,
    ) -> Result<(), S2Error> {
        let guard = self
            .policy
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .check(namespace, verb, caller, read_only_clamp)
            .map_err(|d| S2Error::PolicyDenied(Box::new(d)))
    }

    /// Returns the demand-activated shared [`AudioTapHub`] backing `watch audio.spectrum`.
    pub fn audio_tap_hub(&self) -> &Arc<AudioTapHub> {
        &self.audio_tap_hub
    }

    /// Returns the demand-activated shared [`DisplayCaptureHub`] backing `watch screen.capture` / `watch display.capture`.
    pub fn display_capture_hub(&self) -> &Arc<DisplayCaptureHub> {
        &self.display_capture_hub
    }

    /// Returns the demand-activated shared [`MediaPipelineHub`] backing composed audio/video pipelines.
    pub fn media_pipeline_hub(&self) -> &Arc<MediaPipelineHub> {
        &self.media_pipeline_hub
    }

    /// Subscribes to (or starts on demand) a shared typed media pipeline matching `spec`.
    pub fn subscribe_media_pipeline(
        &self,
        spec: PipelineSpec,
    ) -> Result<MediaPipelineSubscription, S2Error> {
        self.media_pipeline_hub
            .subscribe(&self.adapter, &self.audio_tap_hub, &spec)
    }

    /// Advertises audio/video media codecs and muxers available on this host adapter.
    pub fn media_codecs(&self) -> Vec<String> {
        self.adapter.media_codecs()
    }

    /// Returns live counts of active demand-activated audio taps, display hubs, and media pipelines.
    pub fn active_tap_summary(&self) -> ActiveTapSummary {
        let audio_taps = self.audio_tap_hub.active_tap_count();
        let display_streams = self.display_capture_hub.active_stream_count();
        let media_pipelines = self.media_pipeline_hub.active_pipeline_count();
        ActiveTapSummary {
            audio_taps,
            display_streams,
            media_pipelines,
            total: audio_taps + display_streams + media_pipelines,
        }
    }

    /// Returns S²'s self-describing LinqR query dialect manifest (entities, schemas, clauses).
    pub fn codec_descriptor(&self) -> CodecDescriptor {
        s2_codec().codec().describe()
    }

    /// Returns live hit/miss/eviction telemetry for S²'s process-wide hot query codec cache.
    pub fn codec_stats(&self) -> HotCodecStats {
        s2_codec().stats()
    }

    /// Generates a standards-compliant `syntax = "proto3";` schema for a registered S² entity.
    pub fn proto_schema(&self, entity: &str) -> Result<String, S2Error> {
        s2_codec()
            .codec()
            .proto_schema(entity, Some("s2.v1"))
            .ok_or_else(|| S2Error::UnknownDomain {
                requested: entity.to_owned(),
            })
    }

    /// Encodes JSON query result rows for `entity` into the requested binary or streaming [`WireFormat`].
    pub fn encode_rows_for(
        &self,
        entity: &str,
        rows: &[Value],
        format: WireFormat,
    ) -> Result<Vec<u8>, S2Error> {
        s2_codec()
            .codec()
            .encode_rows(entity, rows, format)
            .map_err(codec_err_to_s2)
    }

    /// Cold, zero-hardware-I/O adapter identity and caller privilege level.
    pub fn adapter_info(&self) -> AdapterInfo {
        self.adapter.info()
    }

    /// Opportunistically queries the configured fleet provider for local Koi horizontal space state.
    pub fn koi_space_summary(&self) -> KoiSpaceSummary {
        self.fleet.koi_space_summary().unwrap_or_default()
    }

    /// Cold, concise micro-manual teaching grammar, domains, operators, verbs, and Web API.
    pub fn help(&self) -> HelpGuide {
        HelpGuide {
            name: "s2".into(),
            summary: "System Substrate — query, audit, mutate & watch host resources via Shell-Native LINQ.".into(),
            grammar: "s2 [this|lan/<host>] <domain> [key] [having <subcol>] [where <expr>] [orderby <f> [asc|desc]] [skip <n>] [take <n>] [select <f1,f2>] [count|exists]".into(),
            domains: vec![
                "this".into(),
                "card".into(),
                "lan".into(),
                "doctor".into(),
                "capabilities".into(),
                "memory".into(),
                "storage".into(),
                "devices".into(),
                "services".into(),
                "processes".into(),
                "sockets".into(),
                "metrics".into(),
            ],
            operators: vec![
                "=".into(),
                "eq".into(),
                "ne".into(),
                "gt".into(),
                "ge".into(),
                "lt".into(),
                "le".into(),
                "contains".into(),
                "startswith".into(),
                "endswith".into(),
                "ieq".into(),
                "in".into(),
                "isnull".into(),
                "isnotnull".into(),
                "and".into(),
                "or".into(),
                "not".into(),
            ],
            verbs: vec![
                "get <ns> [linq_clauses... | mime] | set <ns> <val...> [--dry-run] | run <ns> [args...] [--dry-run]".into(),
                "service <id> start|stop|restart|enable|disable [--dry-run]".into(),
                "explain <service-or-route>".into(),
                "watch <domain> [key] [where ...] [take <n>] [within <dur>] [every <dur>] [--changes-only|--no-initial]".into(),
                "snapshot [path] | diff <path>".into(),
                "lan/<host|all> <cmd>".into(),
                "lan/<host|all> suitable <inference|encoding|build> [vram=12GiB] [ram=16GiB] [cores=8] [disk=20GiB]".into(),
            ],
            combinators: vec![
                "then (sequential / mutate-then-watch)".into(),
                "also (concurrent scatter-gather)".into(),
            ],
            examples: vec![
                "s2 this".into(),
                "s2 describe devices".into(),
                "s2 ask \"gpu vram\"".into(),
                "s2 memory having pools where medium=vram and available_mb ge 4096".into(),
                "s2 services where status=up select id,category,description take 10".into(),
                "s2 lan/all suitable inference vram=12GiB ram=16GiB".into(),
            ],
            web_api: vec![
                "GET /api/this | /api/describe/<domain> | /api/this/<domain>?q=...".into(),
                "GET /api/lan/suitable?profile=inference&vram=12GiB&ram=16GiB".into(),
                "POST /api/exec {\"cmd\":\"...\"} | POST /api/query/<domain> <WireQuery>".into(),
                "GET /api/watch/<domain>?q=... (SSE)".into(),
            ],
        }
    }

    /// Cold discovery overview of all S² domains and host capabilities.
    pub fn describe_overview(&self) -> SubstrateOverview {
        let info = self.adapter.info();
        describe_overview(&info)
    }

    /// Cold schema, enum variants, verbs, and JSON Schema for a single canonical domain.
    pub fn describe_domain(&self, domain: CanonicalDomain) -> DomainDescriptor {
        let info = self.adapter.info();
        describe_domain(domain, &info)
    }

    /// Returns all host capability namespace descriptors reconciled against active capability
    /// policy, caller trust ring, read-only clamp, read-only `setup --check` prerequisites,
    /// and adapter hardware/session cues.
    pub fn reconciled_capabilities(
        &self,
        caller_ring: TrustRing,
        read_only: bool,
    ) -> Vec<NamespaceDescriptor> {
        let policy = self.policy();
        let setup = self.setup_check(None).ok();
        reconcile_namespace_descriptors(
            self.adapter.namespace_capabilities(),
            &policy,
            setup.as_ref(),
            caller_ring,
            read_only,
        )
    }

    /// Returns a single reconciled [`NamespaceDescriptor`] for `path`, if registered on this host.
    pub fn reconciled_capability_descriptor(
        &self,
        path: &NamespacePath,
        caller_ring: TrustRing,
        read_only: bool,
    ) -> Option<NamespaceDescriptor> {
        let lookup_key = path.collection.as_deref().unwrap_or(&path.canonical);
        self.reconciled_capabilities(caller_ring, read_only)
            .into_iter()
            .find(|d| d.namespace.eq_ignore_ascii_case(lookup_key))
    }

    /// Cold descriptor for a single Tier-0 `system.*` capability namespace path (local caller).
    pub fn describe_namespace(&self, path: &NamespacePath) -> Result<NamespaceDescriptor, S2Error> {
        self.describe_namespace_for_caller(path, TrustRing::Local, false)
    }

    /// Reconciled descriptor for a single Tier-0 `system.*` capability namespace path evaluated
    /// for an explicit `caller_ring` and `read_only` daemon posture.
    pub fn describe_namespace_for_caller(
        &self,
        path: &NamespacePath,
        caller_ring: TrustRing,
        read_only: bool,
    ) -> Result<NamespaceDescriptor, S2Error> {
        if let Some(desc) = self.reconciled_capability_descriptor(path, caller_ring, read_only) {
            return Ok(desc);
        }
        Err(self.enrich_capability_unavailable(S2Error::CapabilityUnavailable {
            namespace: path.canonical.clone(),
            host: self.host_label(),
            reason: format!("capability `{}` is not registered on this host", path.canonical),
            siblings: Vec::new(),
        }))
    }

    /// Executes a `capabilities` [`WireQuery`] reconciled for an explicit `caller_ring` and
    /// `read_only` daemon posture (used by HTTP/Web callers so `caller_permitted` and `status`
    /// reflect their actual trust ring).
    pub fn execute_capabilities_for_caller(
        &self,
        query: WireQuery,
        point_key: Option<&str>,
        details: bool,
        caller_ring: TrustRing,
        read_only: bool,
    ) -> Result<S2Response, S2Error> {
        let mut rows: Vec<NamespaceCapabilityRow> = self
            .reconciled_capabilities(caller_ring, read_only)
            .iter()
            .map(NamespaceDescriptor::to_capability_row)
            .collect();
        if let Some(k) = point_key {
            let normalized = NamespacePath::parse(k)
                .map(|p| p.canonical)
                .unwrap_or_else(|_| k.to_owned());
            rows.retain(|r| {
                r.namespace.eq_ignore_ascii_case(&normalized)
                    || r.namespace.eq_ignore_ascii_case(k)
            });
            if rows.is_empty() {
                return Err(S2Error::NotFound {
                    domain: "capabilities".into(),
                    id: k.to_owned(),
                });
            }
        }
        finish_wire_query(
            CanonicalDomain::Capabilities,
            Archetype::topology_and_bindings,
            &rows,
            query,
            details,
        )
    }

    /// Mutates a capability namespace using a raw MIME-typed byte payload (used by CLI `--in` and HTTP `PUT`).
    pub fn execute_namespace_set_blob(
        &self,
        path: &NamespacePath,
        args: &[String],
        mime: &str,
        bytes: &[u8],
        dry_run: bool,
    ) -> Result<S2Response, S2Error> {
        self.validate_namespace_ref_arg(path, args)?;
        self.adapter
            .namespace_set(path, args, Some((mime, bytes)), dry_run)
            .map(S2Response::NamespaceReceipt)
            .map_err(|e| self.enrich_capability_unavailable(e))
    }

    /// Cold natural-language intent resolver mapping goals to exact CLI and Web invocations.
    pub fn ask(&self, query: &str) -> AskResponse {
        let info = self.adapter.info();
        resolve_ask(query, &info)
    }

    /// Runs a read-only OS-aware setup, firewall, privilege, and readiness inspection.
    pub fn setup_check(&self, category: Option<SetupCategory>) -> Result<SetupReport, S2Error> {
        let report = self.adapter.setup_check()?;
        Ok(match category {
            Some(cat) => report.filter_category(cat),
            None => report,
        })
    }

    /// Parses and executes a raw command string.
    pub fn execute_str(&self, cmd: &str) -> Result<S2Response, S2Error> {
        let parsed = parse_command_str(cmd)?;
        self.execute_command(parsed)
    }

    /// Parses and executes pre-tokenized CLI arguments.
    pub fn execute_tokens(&self, tokens: &[String]) -> Result<S2Response, S2Error> {
        let parsed = parse_tokens(tokens)?;
        self.execute_command(parsed)
    }

    /// Executes a pre-parsed [`S2Command`].
    pub fn execute_command(&self, cmd: S2Command) -> Result<S2Response, S2Error> {
        match cmd {
            S2Command::Help => Ok(S2Response::Help(self.help())),
            S2Command::DescribeOverview => Ok(S2Response::DescribeOverview(self.describe_overview())),
            S2Command::DescribeDomain(d) => Ok(S2Response::DescribeDomain(self.describe_domain(d))),
            S2Command::DescribeNamespace(path) => {
                Ok(S2Response::DescribeNamespace(self.describe_namespace(&path)?))
            }
            S2Command::Ask(q) => Ok(S2Response::Ask(self.ask(&q))),
            S2Command::HostRollup => {
                let rollup = assemble_this_rollup(self.adapter.as_ref())?;
                Ok(S2Response::HostRollup(rollup))
            }
            S2Command::Card => {
                let policy = self.policy();
                let mut card = assemble_machine_card_with_policy(
                    self.adapter.as_ref(),
                    CardMode::Local,
                    0,
                    &policy,
                )?;
                let koi = self.koi_space_summary();
                enrich_machine_card_with_koi(&mut card, &koi);
                Ok(S2Response::Card(card))
            }
            S2Command::Doctor => Ok(S2Response::Doctor(self.run_doctor()?)),
            S2Command::Setup { category } => Ok(S2Response::Setup(self.setup_check(category)?)),
            S2Command::Explain(target) => self.execute_explain(&target),
            S2Command::Snapshot { path } => self.execute_snapshot(path),
            S2Command::Diff { path } => self.execute_diff(&path),
            S2Command::FleetExec {
                target_host,
                inner_cmd,
            } => self.execute_fleet(&target_host, &inner_cmd),
            S2Command::WorkloadRecommend { target_host, spec } => self
                .recommend_workload(&target_host, spec)
                .map(S2Response::WorkloadRecommendation),
            S2Command::ServiceAction { id, verb, dry_run } => {
                let mut receipt = self.adapter.service_verb(&id, verb, dry_run)?;
                self.enrich_receipt_horizontal_routes(&id, &mut receipt);
                Ok(S2Response::Mutation(receipt))
            }
            S2Command::NamespaceGet {
                path,
                mime_hint,
                query,
                details,
                capture_opts,
                output_format,
            } => self.execute_namespace_get(
                &path,
                mime_hint.as_deref(),
                query,
                details,
                capture_opts,
                output_format,
            ),
            S2Command::NamespaceSet {
                path,
                args,
                dry_run,
            } => self.execute_namespace_set(&path, &args, dry_run),
            S2Command::NamespaceRun {
                path,
                args,
                dry_run,
            } => self.execute_namespace_run(&path, &args, dry_run),
            S2Command::Watch(spec) => Ok(S2Response::WatchRequired(spec)),
            S2Command::Query(dq) => self.execute_domain_query(dq),
            S2Command::Batch { mode, clauses } => self.execute_batch(mode, clauses),
        }
    }

    /// Executes a [`WireQuery`] JSON AST directly against `domain` (used by Web/MCP clients).
    pub fn execute_wire_query(
        &self,
        domain: CanonicalDomain,
        query: WireQuery,
        point_key: Option<&str>,
    ) -> Result<S2Response, S2Error> {
        self.execute_wire_query_with_details(domain, query, point_key, point_key.is_some())
    }

    /// Executes a [`WireQuery`] JSON AST directly against `domain` with an explicit `details` flag.
    pub fn execute_wire_query_with_details(
        &self,
        domain: CanonicalDomain,
        query: WireQuery,
        point_key: Option<&str>,
        details: bool,
    ) -> Result<S2Response, S2Error> {
        self.execute_wire_query_inner(domain, query, point_key, None, details)
    }

    /// Starts a reactive watch stream over `spec`.
    pub fn watch(
        self: &Arc<Self>,
        spec: WatchSpec,
    ) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
        stream_watch(Arc::clone(self), spec)
    }

    /// Starts a zero-Base64 raw display stream emitting [`DisplayStreamPacket`]s with full
    /// LinqR `where` filtering, `take`, `within`, and shared [`DisplayCaptureHub`] fan-out.
    pub fn subscribe_display_raw(
        self: &Arc<Self>,
        spec: WatchSpec,
    ) -> Pin<Box<dyn Stream<Item = Result<DisplayStreamPacket, S2Error>> + Send>> {
        stream_display_raw(Arc::clone(self), spec)
    }

    /// Starts a demand-activated incremental virtual console diff stream (`system.console`).
    pub fn watch_console(
        self: &Arc<Self>,
        spec: WatchSpec,
    ) -> Pin<Box<dyn Stream<Item = Result<s2_spec::ConsoleDiffEvent, S2Error>> + Send>> {
        watch_console_stream(Arc::clone(self), spec)
    }

    fn execute_batch(
        &self,
        mode: BatchMode,
        clauses: Vec<S2Command>,
    ) -> Result<S2Response, S2Error> {
        match mode {
            BatchMode::Sequential => {
                let mut results = Vec::with_capacity(clauses.len());
                let mut last_mutation: Option<MutationReceipt> = None;

                for clause in clauses {
                    if let S2Command::Watch(mut spec) = clause {
                        if let Some(ref receipt) = last_mutation {
                            // If a preceding service mutation was a dry-run, blocked on elevation,
                            // or failed, skip attaching the convergence watch.
                            if receipt.dry_run
                                || matches!(
                                    receipt.outcome,
                                    ReceiptOutcome::elevation_required
                                        | ReceiptOutcome::failed
                                        | ReceiptOutcome::unsupported_backend
                                )
                            {
                                last_mutation = None;
                                continue;
                            }
                            if spec.take.is_none() && spec.wire_query.filter.is_some() {
                                spec.take = Some(1);
                            }
                        }
                        results.push(S2Response::WatchRequired(spec));
                        last_mutation = None;
                        continue;
                    }

                    let resp = self.execute_command(clause)?;
                    last_mutation = match &resp {
                        S2Response::Mutation(r) => Some(r.clone()),
                        _ => None,
                    };
                    results.push(resp);
                }

                Ok(S2Response::Batch { mode, results })
            }
            BatchMode::Concurrent => {
                let results = std::thread::scope(|s| -> Result<Vec<S2Response>, S2Error> {
                    let handles: Vec<_> = clauses
                        .into_iter()
                        .map(|clause| s.spawn(move || self.execute_command(clause)))
                        .collect();
                    let mut out = Vec::with_capacity(handles.len());
                    for h in handles {
                        let res = h
                            .join()
                            .map_err(|_| S2Error::Adapter("concurrent batch worker panicked".into()))??;
                        out.push(res);
                    }
                    Ok(out)
                })?;
                Ok(S2Response::Batch { mode, results })
            }
        }
    }

    fn run_doctor(&self) -> Result<DoctorReport, S2Error> {
        Ok(collect_host_audit(self.adapter.as_ref())?.doctor)
    }

    fn execute_explain(&self, target: &str) -> Result<S2Response, S2Error> {
        let trimmed = target.trim();
        let target_low = trimmed.to_ascii_lowercase();
        let target_port = parse_target_port(trimmed);
        let prefix_candidate = extract_prefix_candidate(trimmed);

        let koi_summary = self.koi_space_summary();
        let koi_connected = koi_summary.connected;

        let mut steps: Vec<ExplainStep> = Vec::new();
        let mut inspect_cmds: Vec<String> = Vec::new();
        let mut matched_ports: BTreeSet<u64> = BTreeSet::new();
        let mut match_terms: Vec<String> = Vec::new();
        push_unique_term(&mut match_terms, &target_low);
        if let Some(ref pref) = prefix_candidate {
            push_unique_term(&mut match_terms, pref);
        }
        if let Some(port) = target_port {
            matched_ports.insert(port);
        }

        let mut matched_routes: Vec<&KoiRouteInfo> = Vec::new();

        // 1. Horizontal axis (Koi, opportunistic)
        if !koi_connected {
            steps.push(ExplainStep {
                axis: "horizontal".into(),
                layer: "koi".into(),
                status: "unknown".into(),
                detail: "Local mesh router not detected; running host-only trace."
                    .into(),
            });
        } else {
            let koi_raw = self.fleet.koi_explain(trimmed);

            for route in &koi_summary.local_routes {
                let route_port = extract_port_from_upstream(&route.upstream);
                let route_matches = route.prefix.eq_ignore_ascii_case(&target_low)
                    || route.fqdn.eq_ignore_ascii_case(&target_low)
                    || (!target_low.is_empty()
                        && (route.prefix.to_ascii_lowercase().contains(&target_low)
                            || route.fqdn.to_ascii_lowercase().contains(&target_low)
                            || route.url.to_ascii_lowercase().contains(&target_low)))
                    || prefix_candidate
                        .as_deref()
                        .is_some_and(|p| route.prefix.eq_ignore_ascii_case(p))
                    || route_port.is_some_and(|p| matched_ports.contains(&p));

                if route_matches {
                    matched_routes.push(route);
                    if let Some(p) = route_port {
                        matched_ports.insert(p);
                    }
                    push_unique_term(&mut match_terms, &route.prefix.to_ascii_lowercase());
                    let route_target = if !route.url.is_empty() {
                        route.url.as_str()
                    } else {
                        route.fqdn.as_str()
                    };
                    steps.push(ExplainStep {
                        axis: "horizontal".into(),
                        layer: "koi.route".into(),
                        status: "ok".into(),
                        detail: format!(
                            "Route `{}` ({}) -> upstream `{}` (source: {}, loopback_only: {})",
                            route.prefix,
                            route_target,
                            route.upstream,
                            route.source,
                            route.loopback_only
                        ),
                    });
                }
            }

            let mut koi_explain_emitted = false;
            if let Some(val) = koi_raw {
                collect_ports_from_koi_json(&val, &mut matched_ports);

                if let Some(raw_steps) = val.get("steps").and_then(Value::as_array) {
                    for item in raw_steps {
                        let layer = item
                            .get("layer")
                            .or_else(|| item.get("stage"))
                            .or_else(|| item.get("component"))
                            .and_then(Value::as_str)
                            .unwrap_or("koi.explain");
                        let raw_status = item
                            .get("status")
                            .or_else(|| item.get("state"))
                            .and_then(Value::as_str)
                            .unwrap_or("unknown");
                        let detail = item
                            .get("detail")
                            .or_else(|| item.get("message"))
                            .or_else(|| item.get("summary"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        if !detail.is_empty() {
                            steps.push(ExplainStep {
                                axis: "horizontal".into(),
                                layer: layer.to_owned(),
                                status: normalize_explain_status(raw_status).to_owned(),
                                detail: detail.to_owned(),
                            });
                            koi_explain_emitted = true;
                        }
                    }
                }

                if let Some(verdict) = val
                    .get("verdict")
                    .or_else(|| val.get("summary"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let status = val
                        .get("status")
                        .and_then(Value::as_str)
                        .map(normalize_explain_status)
                        .unwrap_or_else(|| infer_status_from_text(verdict));
                    steps.push(ExplainStep {
                        axis: "horizontal".into(),
                        layer: "koi.explain".into(),
                        status: status.to_owned(),
                        detail: verdict.to_owned(),
                    });
                    koi_explain_emitted = true;
                }
            }

            if matched_routes.is_empty() && !koi_explain_emitted {
                let space_label = if koi_summary.space_name.is_empty() {
                    "local"
                } else {
                    koi_summary.space_name.as_str()
                };
                steps.push(ExplainStep {
                    axis: "horizontal".into(),
                    layer: "koi.route".into(),
                    status: "missing".into(),
                    detail: format!(
                        "Connected to mesh space `{space_label}` ({}), but no published local route matched `{trimmed}`.",
                        koi_summary.koi_url
                    ),
                });
            }
        }

        // 2. Vertical axis (S² live host telemetry)
        let HostAuditBundle {
            facts,
            services,
            sockets,
            doctor,
            ..
        } = collect_host_audit(self.adapter.as_ref())?;
        let processes = self.adapter.processes().unwrap_or_default();

        let mut matched_pids: BTreeSet<u64> = BTreeSet::new();

        // First pass: name matches on services and processes
        let mut matched_service_ids: BTreeSet<String> = BTreeSet::new();
        for svc in &services {
            if matches_any_term(&svc.id, &match_terms)
                || matches_any_term(&svc.display_name, &match_terms)
                || matches_any_term(&svc.binary_path, &match_terms)
            {
                matched_service_ids.insert(svc.id.clone());
                if let Some(pid) = svc.pid {
                    matched_pids.insert(pid);
                }
            }
        }

        let mut matched_process_ids: BTreeSet<u64> = BTreeSet::new();
        for proc in &processes {
            if matches_any_term(&proc.name, &match_terms)
                || matches_any_term(&proc.exe_path, &match_terms)
                || matched_pids.contains(&proc.id)
            {
                matched_process_ids.insert(proc.id);
                matched_pids.insert(proc.id);
            }
        }

        // Listening sockets matched by expected port, correlated PID, or process name
        let matched_sockets: Vec<&s2_spec::SocketBinding> = sockets
            .iter()
            .filter(|sock| {
                sock.state == SocketState::listen
                    && (matched_ports.contains(&sock.port)
                        || sock.pid.is_some_and(|pid| matched_pids.contains(&pid))
                        || matches_any_term(&sock.process_name, &match_terms))
            })
            .collect();

        // Back-propagate socket PIDs to catch owning processes & services when traced by port/route
        for sock in &matched_sockets {
            if let Some(pid) = sock.pid {
                matched_pids.insert(pid);
            }
        }
        for svc in &services {
            if svc.pid.is_some_and(|pid| matched_pids.contains(&pid)) {
                matched_service_ids.insert(svc.id.clone());
            }
        }
        for proc in &processes {
            if matched_pids.contains(&proc.id) {
                matched_process_ids.insert(proc.id);
            }
        }

        let matched_services: Vec<&s2_spec::ServiceRecord> = services
            .iter()
            .filter(|s| matched_service_ids.contains(&s.id))
            .collect();
        let self_pid = u64::from(std::process::id());
        let self_owns_socket = matched_sockets.iter().any(|s| s.pid == Some(self_pid));
        let matched_processes: Vec<&s2_spec::ProcessRecord> = processes
            .iter()
            .filter(|p| {
                matched_process_ids.contains(&p.id)
                    && (p.id != self_pid || self_owns_socket || matched_process_ids.len() == 1)
            })
            .collect();

        let mut missing_expected_ports: Vec<u64> = Vec::new();
        for port in &matched_ports {
            if !matched_sockets.iter().any(|s| s.port == *port) {
                missing_expected_ports.push(*port);
            }
        }

        if !matched_sockets.is_empty() {
            for sock in &matched_sockets {
                let has_finding = doctor
                    .findings
                    .iter()
                    .any(|f| f.domain == "sockets" && f.entity_id == sock.id);
                let pid_label = sock
                    .pid
                    .map_or_else(|| "unprivileged".to_owned(), |p| p.to_string());
                steps.push(ExplainStep {
                    axis: "vertical".into(),
                    layer: "s2.sockets".into(),
                    status: if has_finding { "attention" } else { "ok" }.into(),
                    detail: format!(
                        "{:?} {}:{} listening (exposure: {:?}, process: {}, pid: {})",
                        sock.protocol,
                        sock.local_addr,
                        sock.port,
                        sock.exposure,
                        sock.process_name,
                        pid_label
                    ),
                });
                push_unique_cmd(&mut inspect_cmds, format!("s2 sockets where port={}", sock.port));
            }
        }
        if !missing_expected_ports.is_empty() {
            let ports_csv = missing_expected_ports
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            steps.push(ExplainStep {
                axis: "vertical".into(),
                layer: "s2.sockets".into(),
                status: "missing".into(),
                detail: format!(
                    "No listening socket bound on expected port(s): {ports_csv} on host `{}`",
                    facts.hostname
                ),
            });
            push_unique_cmd(
                &mut inspect_cmds,
                format!("s2 sockets where port={}", missing_expected_ports[0]),
            );
        }

        for svc in &matched_services {
            let status = if svc.crashed || svc.status != ServiceStatus::up {
                "attention"
            } else {
                "ok"
            };
            let meaning_suffix = if svc.exit_code != 0 && !svc.exit_code_meaning.trim().is_empty() {
                format!(" ({})", svc.exit_code_meaning)
            } else {
                String::new()
            };
            steps.push(ExplainStep {
                axis: "vertical".into(),
                layer: "s2.services".into(),
                status: status.into(),
                detail: format!(
                    "Service `{}` ({}) status={:?}, exit_code={}{}, dependents_running={}",
                    svc.id,
                    svc.display_name,
                    svc.status,
                    svc.exit_code,
                    meaning_suffix,
                    svc.dependents_running
                ),
            });
            push_unique_cmd(&mut inspect_cmds, format!("s2 service {}", svc.id));
        }

        for proc in &matched_processes {
            let status = if proc.memory_share >= 0.80 {
                "attention"
            } else {
                "ok"
            };
            steps.push(ExplainStep {
                axis: "vertical".into(),
                layer: "s2.processes".into(),
                status: status.into(),
                detail: format!(
                    "Process `{}` (pid {}, working_set={} MiB, threads={})",
                    proc.name, proc.id, proc.working_set_mb, proc.threads
                ),
            });
            push_unique_cmd(&mut inspect_cmds, format!("s2 process {}", proc.id));
        }

        let matched_any_vertical = !matched_sockets.is_empty()
            || !matched_services.is_empty()
            || !matched_processes.is_empty();

        if !matched_any_vertical && missing_expected_ports.is_empty() {
            steps.push(ExplainStep {
                axis: "vertical".into(),
                layer: "s2.host".into(),
                status: "missing".into(),
                detail: format!(
                    "No local listening socket, service, or process matched `{trimmed}` on host `{}`.",
                    facts.hostname
                ),
            });
        }

        // Correlate doctor findings affecting matched entities or host storage/network bottlenecks
        let matched_socket_ids: BTreeSet<&str> =
            matched_sockets.iter().map(|s| s.id.as_str()).collect();
        let mut doctor_step_count = 0usize;
        for finding in &doctor.findings {
            let affects_entity = (finding.domain == "services"
                && matched_service_ids.contains(&finding.entity_id))
                || (finding.domain == "sockets"
                    && matched_socket_ids.contains(finding.entity_id.as_str()))
                || matches_any_term(&finding.entity_id, &match_terms)
                || matches_any_term(&finding.summary, &match_terms);
            let is_host_bottleneck = matches!(
                finding.domain.as_str(),
                "storage" | "devices" | "memory"
            );

            if affects_entity || is_host_bottleneck {
                steps.push(ExplainStep {
                    axis: "vertical".into(),
                    layer: format!("s2.doctor.{}", finding.domain),
                    status: "attention".into(),
                    detail: format!("[{}] {}", finding.code, finding.summary),
                });
                push_unique_cmd(&mut inspect_cmds, finding.inspect_cmd.clone());
                doctor_step_count += 1;
            }
        }
        push_unique_cmd(&mut inspect_cmds, "s2 doctor".into());

        // 3. Synthesize crisp verdict
        let down_service = matched_services
            .iter()
            .find(|s| s.crashed || s.status != ServiceStatus::up);
        let horizontal_attention = steps
            .iter()
            .any(|s| s.axis == "horizontal" && s.status == "attention");
        let vertical_attention_count = steps
            .iter()
            .filter(|s| s.axis == "vertical" && s.status == "attention")
            .count();

        let verdict = if !missing_expected_ports.is_empty() {
            let ports_csv = missing_expected_ports
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            if let Some(svc) = down_service {
                format!(
                    "Unreachable: expected port(s) {ports_csv} not listening and service `{}` is {:?} (exit_code={}).",
                    svc.id, svc.status, svc.exit_code
                )
            } else {
                format!(
                    "Unreachable: `{trimmed}` expects local port(s) {ports_csv}, but no listening socket is bound on `{}`.",
                    facts.hostname
                )
            }
        } else if let Some(svc) = down_service {
            format!(
                "Attention: service `{}` is {:?} (exit_code={}) on host `{}`.",
                svc.id, svc.status, svc.exit_code, facts.hostname
            )
        } else if !matched_any_vertical && matched_routes.is_empty() {
            format!(
                "Not found: no local service, process, listening socket, or published route matched `{trimmed}` on `{}`.",
                facts.hostname
            )
        } else if horizontal_attention || vertical_attention_count > 0 {
            format!(
                "Attention: `{trimmed}` is active on `{}`, with {vertical_attention_count} host finding(s){} requiring review.",
                facts.hostname,
                if doctor_step_count > 0 {
                    format!(" ({doctor_step_count} doctor anomaly/bottleneck)")
                } else {
                    String::new()
                }
            )
        } else if koi_connected && !matched_routes.is_empty() {
            format!(
                "Healthy: `{trimmed}` traced cleanly across mesh routing ({}) and host telemetry on `{}`.",
                matched_routes[0].url, facts.hostname
            )
        } else if koi_connected {
            format!(
                "Healthy (local): `{trimmed}` is active on `{}` (no published route mapped).",
                facts.hostname
            )
        } else {
            format!(
                "Healthy (host-only): `{trimmed}` is active on `{}`.",
                facts.hostname
            )
        };

        Ok(S2Response::Explain(ExplainReport {
            target: trimmed.to_owned(),
            koi_connected,
            verdict,
            steps,
            inspect_cmds,
        }))
    }

    fn enrich_receipt_horizontal_routes(&self, service_id: &str, receipt: &mut MutationReceipt) {
        let koi = self.koi_space_summary();
        if !koi.connected || koi.local_routes.is_empty() {
            return;
        }

        let svc_record = self
            .adapter
            .services(Some(service_id))
            .ok()
            .and_then(|mut v| v.drain(..).next());

        let is_runtime = is_horizontal_runtime_service(
            service_id,
            svc_record.as_ref().map(|s| s.display_name.as_str()),
            svc_record.as_ref().map(|s| s.binary_path.as_str()),
        );

        let mut owned_ports: BTreeSet<u64> = BTreeSet::new();
        if let Some(pid) = svc_record.as_ref().and_then(|s| s.pid)
            && let Ok(sockets) = self.adapter.sockets()
        {
            for sock in sockets {
                if sock.state == SocketState::listen && sock.pid == Some(pid) {
                    owned_ports.insert(sock.port);
                }
            }
        }

        let mut routes: Vec<String> = Vec::new();
        for route in &koi.local_routes {
            let port_match =
                extract_port_from_upstream(&route.upstream).is_some_and(|p| owned_ports.contains(&p));
            if is_runtime || port_match {
                let lhs = if !route.url.trim().is_empty() {
                    route.url.trim()
                } else if !route.fqdn.trim().is_empty() {
                    route.fqdn.trim()
                } else {
                    route.prefix.trim()
                };
                let entry = if route.upstream.trim().is_empty() {
                    lhs.to_owned()
                } else {
                    format!("{lhs} -> {}", route.upstream.trim())
                };
                if !routes.contains(&entry) {
                    routes.push(entry);
                }
            }
        }
        receipt.horizontal_routes = routes;
    }

    fn execute_snapshot(&self, path: Option<String>) -> Result<S2Response, S2Error> {
        let snapshot = capture_host_snapshot(self.adapter.as_ref())?;
        if let Some(ref p) = path {
            let file_path = Path::new(p);
            if let Some(parent) = file_path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|e| {
                    S2Error::Adapter(format!("failed to create snapshot directory `{}`: {e}", parent.display()))
                })?;
            }
            let json = serde_json::to_string_pretty(&snapshot).map_err(|e| {
                S2Error::Adapter(format!("failed to serialize host snapshot: {e}"))
            })?;
            fs::write(file_path, json).map_err(|e| {
                S2Error::Adapter(format!("failed to write snapshot to `{p}`: {e}"))
            })?;
        }
        Ok(S2Response::Snapshot {
            snapshot,
            saved_to: path,
        })
    }

    fn execute_diff(&self, path: &str) -> Result<S2Response, S2Error> {
        let raw = fs::read_to_string(path).map_err(|e| {
            S2Error::Adapter(format!("failed to read baseline snapshot `{path}`: {e}"))
        })?;
        let baseline: HostSnapshot = serde_json::from_str(&raw).map_err(|e| {
            S2Error::Adapter(format!("invalid snapshot JSON in `{path}`: {e}"))
        })?;
        let current = capture_host_snapshot(self.adapter.as_ref())?;
        Ok(S2Response::Diff(HostDiff::between(&baseline, &current)))
    }

    fn execute_fleet(&self, target_host: &str, inner_cmd: &str) -> Result<S2Response, S2Error> {
        let (scope, stripped_cmd) = parse_fleet_scope_prefix(inner_cmd);
        self.execute_fleet_with_scope(target_host, stripped_cmd, scope)
    }

    /// Executes a fleet command or structured query across `target_host` (`all` / `*` or a specific
    /// peer ID) using an explicit [`FleetOrderScope`], sound capability pruning, and bounded
    /// concurrency (`DEFAULT_FLEET_MAX_CONCURRENCY`).
    pub fn execute_fleet_with_scope(
        &self,
        target_host: &str,
        inner_cmd: &str,
        scope: FleetOrderScope,
    ) -> Result<S2Response, S2Error> {
        let trimmed_cmd = inner_cmd.trim();
        let parsed_inner = parse_command_str(trimmed_cmd);

        // Validate global scope semantics upfront before contacting any peer.
        let global_dq: Option<&DomainQuery> = if scope == FleetOrderScope::Global {
            let Ok(S2Command::Query(ref dq)) = parsed_inner else {
                return Err(S2Error::Query {
                    domain: "lan".into(),
                    message: "global fleet scope is only supported for collection queries (e.g. `lan/all global memory ...`)".into(),
                    hint: "Omit `global` to execute non-query commands (`doctor`, `this`, `service ...`) per-host.".into(),
                });
            };
            if schema_for_domain(dq.domain).is_none() {
                return Err(S2Error::Query {
                    domain: dq.domain.name().into(),
                    message: format!(
                        "global fleet scope is not supported for singleton domain `{}`",
                        dq.domain.name()
                    ),
                    hint: "Omit `global` to run singleton commands per-host.".into(),
                });
            }
            if dq.having.is_some() {
                return Err(S2Error::Query {
                    domain: dq.domain.name().into(),
                    message: "global fleet scope does not support `having` sub-collection clauses (`having` is evaluated per-host only)".into(),
                    hint: "Omit `global` to evaluate `having` per-host, or filter on primary domain fields.".into(),
                });
            }
            if dq.wire_query.skip.is_some_and(|s| s > 0) && dq.wire_query.order_by.is_empty() {
                return Err(S2Error::Query {
                    domain: dq.domain.name().into(),
                    message: "deterministic global `skip` requires an explicit `orderby` clause".into(),
                    hint: "Add `orderby <field> [asc|desc]` before `skip <n>` when using `global` scope.".into(),
                });
            }
            if dq.wire_query.group_by.is_some() || dq.wire_query.summarize.is_some() {
                return Err(S2Error::Query {
                    domain: dq.domain.name().into(),
                    message: "global fleet scope does not support `group_by` or `summarize` (evaluated per-host only)".into(),
                    hint: "Omit `global` to run grouped summaries per-host, or use `count`/`exists`/`orderby`+`take` globally.".into(),
                });
            }
            Some(dq)
        } else {
            None
        };

        let requires_vram = match &parsed_inner {
            Ok(S2Command::Query(dq)) if dq.domain == CanonicalDomain::Memory => dq
                .wire_query
                .filter
                .as_ref()
                .is_some_and(wire_filter_conclusively_requires_vram),
            _ => false,
        };

        // Build structured VersionedWireQuery when dispatching a supported collection query.
        let mut injected_sort_fields: Vec<String> = Vec::new();
        let wire_req: Option<VersionedWireQuery> = match &parsed_inner {
            Ok(S2Command::Query(dq))
                if dq.having.is_none()
                    && schema_for_domain(dq.domain).is_some()
                    && self.fleet.supports_wire_query() =>
            {
                let mut peer_wq = dq.wire_query.clone();
                if scope == FleetOrderScope::Global {
                    peer_wq.skip = None;
                    if peer_wq.terminal.is_none() {
                        if !peer_wq.order_by.is_empty()
                            && let Some(global_take) = dq.wire_query.take
                        {
                            let upper = dq
                                .wire_query
                                .skip
                                .unwrap_or(0)
                                .saturating_add(global_take)
                                .min(DEFAULT_WIRE_LIMITS.max_take);
                            peer_wq.take = Some(upper);
                        } else {
                            peer_wq.take = None;
                        }
                    }
                    if let Some(ref mut sel) = peer_wq.select {
                        for sort in &peer_wq.order_by {
                            if !sel.iter().any(|f| f == &sort.field) {
                                sel.push(sort.field.clone());
                                injected_sort_fields.push(sort.field.clone());
                            }
                        }
                    }
                }
                Some(VersionedWireQuery::new(
                    dq.domain.name(),
                    dq.point_key.clone(),
                    peer_wq,
                    dq.details || dq.point_key.is_some(),
                ))
            }
            _ => None,
        };

        let cards = self.fleet.discover_cards()?;
        let is_all = target_host.eq_ignore_ascii_case("all") || target_host == "*";
        let prune_vram = is_all && requires_vram;

        enum PeerSlot {
            Skipped {
                host: String,
                reason: String,
            },
            Executed {
                host: String,
                outcome: Box<Result<S2Response, (FleetFailureKind, String)>>,
            },
        }

        let target_cards: Vec<MachineCard> = if is_all {
            cards
        } else {
            let matched = cards
                .into_iter()
                .find(|c| c.id.eq_ignore_ascii_case(target_host));
            let Some(peer) = matched else {
                return Err(S2Error::NotFound {
                    domain: "lan".into(),
                    id: target_host.to_owned(),
                });
            };
            vec![peer]
        };

        let total_slots = target_cards.len();
        let mut initial_slots: Vec<Option<PeerSlot>> = (0..total_slots).map(|_| None).collect();
        let mut work_items: Vec<(usize, &MachineCard)> = Vec::new();

        for (idx, card) in target_cards.iter().enumerate() {
            if prune_vram
                && let Some(reason) = can_conclusively_prune_peer_for_vram(card)
            {
                initial_slots[idx] = Some(PeerSlot::Skipped {
                    host: card.id.clone(),
                    reason,
                });
            } else {
                work_items.push((idx, card));
            }
        }

        let exec_one = |peer: &MachineCard| -> Result<S2Response, (FleetFailureKind, String)> {
            if let Some(ref req) = wire_req {
                self.fleet.remote_wire_query(peer, req)
            } else {
                self.fleet
                    .remote_exec(peer, trimmed_cmd)
                    .map_err(|e| (classify_s2_error_for_fleet(&e), e.to_string()))
            }
        };

        if work_items.len() <= 1 {
            for (idx, peer) in work_items {
                let outcome = exec_one(peer);
                initial_slots[idx] = Some(PeerSlot::Executed {
                    host: peer.id.clone(),
                    outcome: Box::new(outcome),
                });
            }
        } else {
            let worker_count = work_items.len().clamp(1, DEFAULT_FLEET_MAX_CONCURRENCY);
            let queue = Mutex::new(VecDeque::from(work_items));
            let slots_mutex = Mutex::new(initial_slots);

            std::thread::scope(|s| {
                for _ in 0..worker_count {
                    let queue_ref = &queue;
                    let slots_ref = &slots_mutex;
                    let exec_ref = &exec_one;
                    s.spawn(move || {
                        loop {
                            let next = {
                                let mut guard = queue_ref
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                guard.pop_front()
                            };
                            let Some((idx, peer)) = next else {
                                break;
                            };
                            let outcome = exec_ref(peer);
                            let mut out_guard = slots_ref
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            out_guard[idx] = Some(PeerSlot::Executed {
                                host: peer.id.clone(),
                                outcome: Box::new(outcome),
                            });
                        }
                    });
                }
            });

            initial_slots = slots_mutex
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }

        let mut queried_hosts = Vec::new();
        let mut skipped_hosts = Vec::new();
        let mut results = Vec::new();
        let mut failures = Vec::new();
        let mut peer_outcomes = Vec::with_capacity(total_slots);

        for slot in initial_slots.into_iter().flatten() {
            match slot {
                PeerSlot::Skipped { host, reason } => {
                    skipped_hosts.push(host.clone());
                    peer_outcomes.push(FleetPeerOutcome {
                        host,
                        status: FleetPeerStatus::SkippedByCapability,
                        skip_reason: Some(reason),
                        failure_kind: None,
                        error: None,
                        row_count: None,
                    });
                }
                PeerSlot::Executed { host, outcome } => {
                    queried_hosts.push(host.clone());
                    match *outcome {
                        Ok(response) => {
                            let row_count = match &response {
                                S2Response::QueryResult { rows, .. } => Some(rows.len()),
                                S2Response::ScalarCount { count, .. } => {
                                    usize::try_from(*count).ok()
                                }
                                S2Response::ScalarExists { exists, .. } => {
                                    Some(usize::from(*exists))
                                }
                                _ => None,
                            };
                            peer_outcomes.push(FleetPeerOutcome {
                                host: host.clone(),
                                status: FleetPeerStatus::Queried,
                                skip_reason: None,
                                failure_kind: None,
                                error: None,
                                row_count,
                            });
                            results.push(FleetHostResponse { host, response });
                        }
                        Err((kind, error)) => {
                            peer_outcomes.push(FleetPeerOutcome {
                                host: host.clone(),
                                status: FleetPeerStatus::Failed,
                                skip_reason: None,
                                failure_kind: Some(kind),
                                error: Some(error.clone()),
                                row_count: None,
                            });
                            failures.push(FleetHostFailure { host, kind, error });
                        }
                    }
                }
            }
        }

        let aggregation = global_dq.map(|dq| {
            compute_global_fleet_aggregation(&dq.wire_query, &results, &injected_sort_fields)
        });

        if !injected_sort_fields.is_empty() {
            for item in &mut results {
                if let S2Response::QueryResult { rows, .. } = &mut item.response {
                    for row in rows.iter_mut() {
                        strip_injected_fields(row, &injected_sort_fields);
                    }
                }
            }
        }

        Ok(S2Response::FleetResult {
            target: target_host.to_owned(),
            scope,
            queried_hosts,
            skipped_hosts,
            failures,
            results,
            peer_outcomes,
            aggregation,
        })
    }

    /// Evaluates read-only workload placement recommendations across `target_host`
    /// (`"this"`, `"all"`, `"*"`, or a single peer host ID) using the current wall clock.
    pub fn recommend_workload(
        &self,
        target_host: &str,
        spec: WorkloadSpec,
    ) -> Result<WorkloadRecommendationReport, S2Error> {
        self.recommend_workload_at(target_host, spec, crate::adapter::now_epoch_ms())
    }

    /// Evaluates read-only workload placement recommendations with an explicit observation clock
    /// (`now_ms`, Unix epoch ms) for deterministic testing and reproducible freshness enforcement.
    ///
    /// Strictly read-only: never reserves resources, launches workloads, installs software,
    /// or mutates host state.
    pub fn recommend_workload_at(
        &self,
        target_host: &str,
        spec: WorkloadSpec,
        now_ms: u64,
    ) -> Result<WorkloadRecommendationReport, S2Error> {
        let want_storage = spec.min_disk_mb.is_some();

        if target_host.eq_ignore_ascii_case("this") {
            let policy = self.policy();
            let mut card = assemble_machine_card_with_policy(
                self.adapter.as_ref(),
                CardMode::Local,
                0,
                &policy,
            )?;
            // Standalone single-machine evaluation does not require Koi mesh enrollment.
            card.trust = CardTrust::Verified;

            let anomalies = collect_host_audit(self.adapter.as_ref())
                .map(|b| b.doctor.findings)
                .unwrap_or_default();

            let local_evidence = match self.adapter.memory_pools() {
                Err(e) => PeerWorkloadEvidence {
                    card,
                    observed_at_ms: None,
                    refreshed: false,
                    refresh_error: Some((classify_s2_error_for_fleet(&e), e.to_string())),
                    memory_pools: None,
                    storage_volumes: None,
                    anomalies,
                },
                Ok(pools) => {
                    if want_storage {
                        match self.adapter.storage_volumes() {
                            Ok(vols) => PeerWorkloadEvidence {
                                card,
                                observed_at_ms: Some(now_ms),
                                refreshed: true,
                                refresh_error: None,
                                memory_pools: Some(pools),
                                storage_volumes: Some(vols),
                                anomalies,
                            },
                            Err(e) => PeerWorkloadEvidence {
                                card,
                                observed_at_ms: None,
                                refreshed: false,
                                refresh_error: Some((
                                    classify_s2_error_for_fleet(&e),
                                    e.to_string(),
                                )),
                                memory_pools: Some(pools),
                                storage_volumes: None,
                                anomalies,
                            },
                        }
                    } else {
                        PeerWorkloadEvidence {
                            card,
                            observed_at_ms: Some(now_ms),
                            refreshed: true,
                            refresh_error: None,
                            memory_pools: Some(pools),
                            storage_volumes: None,
                            anomalies,
                        }
                    }
                }
            };

            return Ok(evaluate_workload_recommendations(
                "this",
                spec,
                now_ms,
                vec![local_evidence],
            ));
        }

        let cards = self.fleet.discover_cards()?;
        let is_all = target_host.eq_ignore_ascii_case("all") || target_host == "*";
        let target_cards: Vec<MachineCard> = if is_all {
            cards
        } else {
            let matched = cards
                .into_iter()
                .find(|c| c.id.eq_ignore_ascii_case(target_host));
            let Some(peer) = matched else {
                return Err(S2Error::NotFound {
                    domain: "lan".into(),
                    id: target_host.to_owned(),
                });
            };
            vec![peer]
        };

        let total_slots = target_cards.len();
        let mut slots: Vec<Option<PeerWorkloadEvidence>> = (0..total_slots).map(|_| None).collect();
        let mut work_items: Vec<(usize, MachineCard)> = Vec::new();

        for (idx, card) in target_cards.into_iter().enumerate() {
            if spec.require_verified && card.trust != CardTrust::Verified {
                let observed_at_ms = self.fleet.peer_last_observed_ms(&card);
                slots[idx] = Some(PeerWorkloadEvidence {
                    card,
                    observed_at_ms,
                    refreshed: false,
                    refresh_error: None,
                    memory_pools: None,
                    storage_volumes: None,
                    anomalies: Vec::new(),
                });
            } else if spec.profile.requires_gpu()
                && can_conclusively_prune_peer_for_vram(&card).is_some()
            {
                slots[idx] = Some(PeerWorkloadEvidence {
                    card,
                    observed_at_ms: Some(now_ms),
                    refreshed: false,
                    refresh_error: None,
                    memory_pools: None,
                    storage_volumes: None,
                    anomalies: Vec::new(),
                });
            } else {
                work_items.push((idx, card));
            }
        }

        let refresh_one = |card: MachineCard| -> PeerWorkloadEvidence {
            let mem_res = fetch_peer_domain_rows::<MemoryPool>(self.fleet.as_ref(), &card, "memory");
            let memory_pools = match mem_res {
                Ok(pools) => pools,
                Err((kind, err)) => {
                    let observed_at_ms = self.fleet.peer_last_observed_ms(&card);
                    return PeerWorkloadEvidence {
                        card,
                        observed_at_ms,
                        refreshed: false,
                        refresh_error: Some((kind, err)),
                        memory_pools: None,
                        storage_volumes: None,
                        anomalies: Vec::new(),
                    };
                }
            };

            let storage_volumes = if want_storage {
                match fetch_peer_domain_rows::<StorageVolume>(self.fleet.as_ref(), &card, "storage")
                {
                    Ok(vols) => Some(vols),
                    Err((kind, err)) => {
                        let observed_at_ms = self.fleet.peer_last_observed_ms(&card);
                        return PeerWorkloadEvidence {
                            card,
                            observed_at_ms,
                            refreshed: false,
                            refresh_error: Some((kind, err)),
                            memory_pools: Some(memory_pools),
                            storage_volumes: None,
                            anomalies: Vec::new(),
                        };
                    }
                }
            } else {
                None
            };

            let anomalies: Vec<AnomalyFinding> = if card.health == CardHealth::Attention {
                match self.fleet.remote_exec(&card, "doctor") {
                    Ok(S2Response::Doctor(report)) => report.findings,
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            };

            PeerWorkloadEvidence {
                card,
                observed_at_ms: Some(now_ms),
                refreshed: true,
                refresh_error: None,
                memory_pools: Some(memory_pools),
                storage_volumes,
                anomalies,
            }
        };

        if work_items.len() <= 1 {
            for (idx, card) in work_items {
                slots[idx] = Some(refresh_one(card));
            }
        } else {
            let worker_count = work_items.len().clamp(1, DEFAULT_FLEET_MAX_CONCURRENCY);
            let queue = Mutex::new(VecDeque::from(work_items));
            let slots_mutex = Mutex::new(slots);

            std::thread::scope(|s| {
                for _ in 0..worker_count {
                    let queue_ref = &queue;
                    let slots_ref = &slots_mutex;
                    let refresh_ref = &refresh_one;
                    s.spawn(move || {
                        loop {
                            let next = {
                                let mut guard = queue_ref
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                guard.pop_front()
                            };
                            let Some((idx, card)) = next else {
                                break;
                            };
                            let ev = refresh_ref(card);
                            let mut out_guard = slots_ref
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            out_guard[idx] = Some(ev);
                        }
                    });
                }
            });

            slots = slots_mutex
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }

        let evidences: Vec<PeerWorkloadEvidence> = slots.into_iter().flatten().collect();
        Ok(evaluate_workload_recommendations(
            target_host,
            spec,
            now_ms,
            evidences,
        ))
    }

    fn execute_domain_query(&self, dq: DomainQuery) -> Result<S2Response, S2Error> {
        let details = dq.details || dq.point_key.is_some();
        self.execute_wire_query_inner(
            dq.domain,
            dq.wire_query,
            dq.point_key.as_deref(),
            dq.having.as_ref(),
            details,
        )
    }

    fn execute_wire_query_inner(
        &self,
        domain: CanonicalDomain,
        query: WireQuery,
        point_key: Option<&str>,
        having: Option<&HavingClause>,
        details: bool,
    ) -> Result<S2Response, S2Error> {
        match domain {
            CanonicalDomain::This => {
                let rollup = assemble_this_rollup(self.adapter.as_ref())?;
                Ok(S2Response::HostRollup(rollup))
            }
            CanonicalDomain::Card => {
                let policy = self.policy();
                let mut card = assemble_machine_card_with_policy(
                    self.adapter.as_ref(),
                    CardMode::Local,
                    0,
                    &policy,
                )?;
                let koi = self.koi_space_summary();
                enrich_machine_card_with_koi(&mut card, &koi);
                Ok(S2Response::Card(card))
            }
            CanonicalDomain::Lan => {
                let mut rows = self.fleet.discover_cards()?;
                if let Some(k) = point_key {
                    rows.retain(|r| r.id.eq_ignore_ascii_case(k));
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "lan".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                finish_wire_query(
                    domain,
                    Archetype::topology_and_bindings,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Doctor => Ok(S2Response::Doctor(self.run_doctor()?)),
            CanonicalDomain::Capabilities => {
                self.execute_capabilities_for_caller(
                    query,
                    point_key,
                    details,
                    TrustRing::Local,
                    false,
                )
            }
            CanonicalDomain::Memory => {
                let mut rows = self.adapter.memory_pools()?;
                if let Some(k) = point_key {
                    rows.retain(|r| r.id.eq_ignore_ascii_case(k));
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "memory".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                finish_wire_query(
                    domain,
                    Archetype::pool_and_claims,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Storage => {
                let mut rows = self.adapter.storage_volumes()?;
                if let Some(k) = point_key {
                    let norm = k.trim_end_matches(['\\', ':']);
                    rows.retain(|r| {
                        r.id.eq_ignore_ascii_case(norm) || r.id.eq_ignore_ascii_case(k)
                    });
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "storage".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                finish_wire_query(
                    domain,
                    Archetype::pool_and_claims,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Devices => {
                let (mut rows, exports) = self.adapter.devices()?;
                if let Some(k) = point_key {
                    rows.retain(|r| r.id.eq_ignore_ascii_case(k));
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "devices".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                if let Some(h) = having
                    && h.subcollection.eq_ignore_ascii_case("exports")
                {
                    let mut exp_query = h.wire_query.clone();
                    exp_query.select = Some(vec!["device_id".into()]);
                    let matched_exports = exp_query
                        .execute_sync(&exports, None, DEFAULT_WIRE_LIMITS)
                        .map_err(|e| map_wire_error(CanonicalDomain::Devices, "devices.exports", e))?;
                    let matching_ids: HashSet<String> = matched_exports
                        .into_iter()
                        .filter_map(|v| {
                            v.get("device_id")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                        })
                        .collect();
                    rows.retain(|d| matching_ids.contains(&d.id));
                }
                finish_wire_query(
                    domain,
                    Archetype::topology_and_bindings,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Services => {
                let mut rows = self.adapter.services(point_key)?;
                if let Some(k) = point_key
                    && rows.is_empty()
                {
                    return Err(S2Error::NotFound {
                        domain: "services".into(),
                        id: k.to_owned(),
                    });
                }
                if let Some(h) = having
                    && h.subcollection.eq_ignore_ascii_case("dependencies")
                {
                    let deps = self.adapter.service_dependencies()?;
                    let mut dep_query = h.wire_query.clone();
                    dep_query.select = Some(vec!["service_id".into()]);
                    let matched_deps = dep_query
                        .execute_sync(&deps, None, DEFAULT_WIRE_LIMITS)
                        .map_err(|e| {
                            map_wire_error(CanonicalDomain::Services, "services.dependencies", e)
                        })?;
                    let matching_ids: HashSet<String> = matched_deps
                        .into_iter()
                        .filter_map(|v| {
                            v.get("service_id")
                                .and_then(Value::as_str)
                                .map(|s| s.to_ascii_lowercase())
                        })
                        .collect();
                    rows.retain(|s| matching_ids.contains(&s.id.to_ascii_lowercase()));
                }
                finish_wire_query(
                    domain,
                    Archetype::lifecycle_entities,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Processes => {
                let mut rows = self.adapter.processes()?;
                if let Some(k) = point_key {
                    let pid = k.parse::<u64>().ok();
                    rows.retain(|r| pid.is_some_and(|p| r.id == p));
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "processes".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                finish_wire_query(
                    domain,
                    Archetype::lifecycle_entities,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Sockets => {
                let mut rows = self.adapter.sockets()?;
                if let Some(k) = point_key {
                    rows.retain(|r| r.id.eq_ignore_ascii_case(k));
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "sockets".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                finish_wire_query(
                    domain,
                    Archetype::topology_and_bindings,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Metrics => {
                let mut rows = self.adapter.metrics()?;
                if let Some(k) = point_key {
                    rows.retain(|r| r.id.eq_ignore_ascii_case(k));
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "metrics".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                finish_wire_query(
                    domain,
                    Archetype::signals_and_streams,
                    &rows,
                    query,
                    details,
                )
            }
        }
    }

    fn host_label(&self) -> String {
        self.adapter
            .host_facts()
            .map(|f| f.hostname)
            .unwrap_or_else(|_| self.adapter.info().adapter_id)
    }

    fn execute_namespace_get(
        &self,
        path: &NamespacePath,
        mime_hint: Option<&str>,
        query: Option<WireQuery>,
        details: bool,
        capture_opts: Option<DisplayCaptureOptions>,
        output_format: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        if path.item_key.is_none() {
            match path.canonical.as_str() {
                "system.audio.devices" => {
                    let rows = self
                        .adapter
                        .namespace_audio_devices()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    return finish_typed_wire_query(
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::AudioDeviceRecord::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.audio.devices.playback" => {
                    let rows: Vec<_> = self
                        .adapter
                        .namespace_audio_devices()
                        .map_err(|e| self.enrich_capability_unavailable(e))?
                        .into_iter()
                        .filter(|d| d.direction == AudioDirection::Playback)
                        .collect();
                    return finish_typed_wire_query(
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::AudioDeviceRecord::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.audio.devices.recording" => {
                    let rows: Vec<_> = self
                        .adapter
                        .namespace_audio_devices()
                        .map_err(|e| self.enrich_capability_unavailable(e))?
                        .into_iter()
                        .filter(|d| d.direction == AudioDirection::Recording)
                        .collect();
                    return finish_typed_wire_query(
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::AudioDeviceRecord::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.clipboard.mime" => {
                    let rows = self
                        .adapter
                        .namespace_clipboard_mimes()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    return finish_typed_wire_query(
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::ClipboardMimeEntry::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.display" => {
                    let monitors = self
                        .adapter
                        .namespace_display_monitors()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    let primary = monitors
                        .iter()
                        .find(|m| m.primary)
                        .or_else(|| monitors.first());
                    let mut entries = std::collections::BTreeMap::new();
                    entries.insert("monitor_count".into(), serde_json::json!(monitors.len()));
                    entries.insert(
                        "primary".into(),
                        serde_json::json!(primary.map(|m| m.id.as_str()).unwrap_or("")),
                    );
                    entries.insert(
                        "resolution".into(),
                        serde_json::json!(
                            primary
                                .map(|m| format!("{}x{}", m.width, m.height))
                                .unwrap_or_default()
                        ),
                    );
                    entries.insert("preview_width".into(), serde_json::json!(320));
                    let backend = self
                        .adapter
                        .namespace_capabilities()
                        .into_iter()
                        .find(|d| d.namespace == "system.display")
                        .map(|d| d.backend)
                        .unwrap_or_else(|| self.adapter.info().adapter_id);
                    return Ok(S2Response::NamespaceRead(NamespaceReadReport {
                        namespace: "system.display".into(),
                        kind: NamespaceKind::Subtree,
                        access: NamespaceAccess::Ro,
                        sensitivity: NamespaceSensitivity::Public,
                        backend,
                        value: NamespaceValue::Subtree { entries },
                    }));
                }
                "system.display.monitors" => {
                    let rows = self
                        .adapter
                        .namespace_display_monitors()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    return finish_typed_wire_query(
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::DisplayMonitorRecord::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.display.capture" => {
                    return self.execute_display_capture(
                        path,
                        None,
                        false,
                        capture_opts,
                        output_format,
                    );
                }
                "system.display.preview" => {
                    return self.execute_display_capture(
                        path,
                        None,
                        true,
                        capture_opts,
                        output_format,
                    );
                }
                "system.console.vts" => {
                    let rows = self
                        .adapter
                        .namespace_console_vts()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    return finish_typed_wire_query(
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::ConsoleVtRecord::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.packages" => {
                    let rows = self
                        .adapter
                        .namespace_packages()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    return finish_typed_wire_query(
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::PackageRecord::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.packages.updates" => {
                    let rows = self
                        .adapter
                        .namespace_package_updates()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    return finish_typed_wire_query(
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::PackageRecord::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.console" => {
                    return self.execute_console_read(path, None, mime_hint, output_format);
                }
                _ => {}
            }
        } else if path.collection.as_deref() == Some("system.console")
            && path.member.is_none()
            && let Some(vt_key) = path.item_key.as_deref()
        {
            return self.execute_console_read(path, Some(vt_key), mime_hint, output_format);
        } else if path.collection.as_deref() == Some("system.display.capture")
            && path.member.is_none()
            && let Some(item_key) = path.item_key.as_deref()
        {
            return self.execute_display_capture(
                path,
                Some(item_key),
                false,
                capture_opts,
                output_format,
            );
        } else if path.collection.as_deref() == Some("system.display.preview")
            && path.member.is_none()
            && let Some(item_key) = path.item_key.as_deref()
        {
            return self.execute_display_capture(
                path,
                Some(item_key),
                true,
                capture_opts,
                output_format,
            );
        } else if path.collection.as_deref() == Some("system.display.monitors")
            && let Some(item_key) = path.item_key.as_deref()
        {
            return match path.member.as_deref() {
                None => {
                    let monitors = self
                        .adapter
                        .namespace_display_monitors()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    let mon = monitors
                        .into_iter()
                        .find(|m| m.id.eq_ignore_ascii_case(item_key))
                        .ok_or_else(|| S2Error::NotFound {
                            domain: "system.display.monitors".into(),
                            id: item_key.to_owned(),
                        })?;
                    let mut entries = std::collections::BTreeMap::new();
                    entries.insert("id".into(), serde_json::json!(mon.id));
                    entries.insert("native_id".into(), serde_json::json!(mon.native_id));
                    entries.insert("name".into(), serde_json::json!(mon.name));
                    entries.insert("width".into(), serde_json::json!(mon.width));
                    entries.insert("height".into(), serde_json::json!(mon.height));
                    entries.insert("x".into(), serde_json::json!(mon.x));
                    entries.insert("y".into(), serde_json::json!(mon.y));
                    entries.insert("refresh_hz".into(), serde_json::json!(mon.refresh_hz));
                    entries.insert("scale".into(), serde_json::json!(mon.scale));
                    entries.insert("primary".into(), serde_json::json!(mon.primary));
                    let backend = self
                        .adapter
                        .namespace_capabilities()
                        .into_iter()
                        .find(|d| d.namespace == "system.display.monitors")
                        .map(|d| d.backend)
                        .unwrap_or_else(|| self.adapter.info().adapter_id);
                    Ok(S2Response::NamespaceRead(NamespaceReadReport {
                        namespace: path.canonical.clone(),
                        kind: NamespaceKind::Subtree,
                        access: NamespaceAccess::Ro,
                        sensitivity: NamespaceSensitivity::Public,
                        backend,
                        value: NamespaceValue::Subtree { entries },
                    }))
                }
                Some("capture") => self.execute_display_capture(
                    path,
                    Some(item_key),
                    false,
                    capture_opts,
                    output_format,
                ),
                Some("preview") => self.execute_display_capture(
                    path,
                    Some(item_key),
                    true,
                    capture_opts,
                    output_format,
                ),
                Some(other) => Err(self.enrich_capability_unavailable(
                    S2Error::CapabilityUnavailable {
                        namespace: path.canonical.clone(),
                        host: self.host_label(),
                        reason: format!(
                            "display monitor `{item_key}` does not expose property `{other}` (supported: capture, preview)"
                        ),
                        siblings: Vec::new(),
                    },
                )),
            };
        }

        if path.canonical == "system.power"
            || path.canonical == "system.power.reboot_required"
            || path.canonical == "system.power.wol"
            || path.canonical == "system.power.wol.cache"
        {
            return self.execute_power_get(path);
        }
        if path.canonical == "system.session" || path.canonical == "system.session.uptime" {
            return self.execute_session_get(path);
        }
        if path.canonical == "system.substrate" || path.canonical == "system.substrate.uptime" {
            return self.execute_substrate_get(path);
        }
        if path.canonical == "system.packages.managers" {
            return self.execute_package_managers_get(path);
        }
        if path.canonical == "system.update" {
            return self.execute_system_update_get(path);
        }

        self.adapter
            .namespace_get(path, mime_hint)
            .map(S2Response::NamespaceRead)
            .map_err(|e| self.enrich_capability_unavailable(e))
    }

    fn execute_package_managers_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let managers = self
            .adapter
            .package_managers()
            .map_err(|e| self.enrich_capability_unavailable(e))?;
        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.packages")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);
        let mut entries = std::collections::BTreeMap::new();
        entries.insert("count".into(), serde_json::json!(managers.len()));
        entries.insert("managers".into(), serde_json::json!(managers));
        Ok(S2Response::NamespaceRead(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend,
            value: NamespaceValue::Subtree { entries },
        }))
    }

    fn execute_system_update_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let status = self
            .adapter
            .system_update_status()
            .map_err(|e| self.enrich_capability_unavailable(e))?;
        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.update")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);
        let mut entries = std::collections::BTreeMap::new();
        entries.insert(
            "auto_update_enabled".into(),
            serde_json::json!(status.auto_update_enabled),
        );
        entries.insert(
            "auto_update_schedule".into(),
            serde_json::json!(status.auto_update_schedule),
        );
        entries.insert("state".into(), serde_json::json!(status.state));
        entries.insert(
            "last_run_at_ms".into(),
            serde_json::json!(status.last_run_at_ms),
        );
        entries.insert("last_outcome".into(), serde_json::json!(status.last_outcome));
        entries.insert("tracks".into(), serde_json::json!(status.tracks));
        entries.insert(
            "pending_software_count".into(),
            serde_json::json!(status.pending_software_count),
        );
        entries.insert(
            "pending_security_count".into(),
            serde_json::json!(status.pending_security_count),
        );
        entries.insert(
            "pending_firmware_count".into(),
            serde_json::json!(status.pending_firmware_count),
        );
        entries.insert(
            "firmware_updates".into(),
            serde_json::json!(status.firmware_updates),
        );
        entries.insert(
            "reboot_required".into(),
            serde_json::json!(status.reboot_required),
        );
        entries.insert("supports_run".into(), serde_json::json!(status.supports_run));
        entries.insert("detail".into(), serde_json::json!(status.detail));
        entries.insert("active_job".into(), serde_json::json!(status.active_job));
        Ok(S2Response::NamespaceRead(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend,
            value: NamespaceValue::Subtree { entries },
        }))
    }

    fn execute_power_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let status = self
            .adapter
            .power_status()
            .map_err(|e| self.enrich_capability_unavailable(e))?;

        // Opportunistically refresh this host's own NIC MACs in the local WoL cache.
        if let Ok(facts) = self.adapter.host_facts() {
            self.wol_cache
                .record_host_nics(&facts.hostname, Some(&facts.os_family), &status.wol_nics);
        }

        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.power")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);

        match path.canonical.as_str() {
            "system.power" => {
                let mut entries = std::collections::BTreeMap::new();
                entries.insert(
                    "reboot_required".into(),
                    serde_json::json!(status.reboot_required),
                );
                entries.insert(
                    "reboot_reasons".into(),
                    serde_json::json!(status.reboot_reasons),
                );
                entries.insert(
                    "supports_suspend".into(),
                    serde_json::json!(status.supports_suspend),
                );
                entries.insert("wol_nics".into(), serde_json::json!(status.wol_nics));
                entries.insert(
                    "pending_action".into(),
                    serde_json::json!(status.pending_action),
                );
                Ok(S2Response::NamespaceRead(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Public,
                    backend,
                    value: NamespaceValue::Subtree { entries },
                }))
            }
            "system.power.reboot_required" => {
                let mut entries = std::collections::BTreeMap::new();
                entries.insert(
                    "reboot_required".into(),
                    serde_json::json!(status.reboot_required),
                );
                entries.insert("reasons".into(), serde_json::json!(status.reboot_reasons));
                Ok(S2Response::NamespaceRead(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Public,
                    backend,
                    value: NamespaceValue::Subtree { entries },
                }))
            }
            "system.power.wol" => {
                let mut entries = std::collections::BTreeMap::new();
                entries.insert("nics".into(), serde_json::json!(status.wol_nics));
                entries.insert("count".into(), serde_json::json!(status.wol_nics.len()));
                Ok(S2Response::NamespaceRead(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Public,
                    backend,
                    value: NamespaceValue::Subtree { entries },
                }))
            }
            "system.power.wol.cache" => {
                let cached = self.wol_cache.list();
                let mut entries = std::collections::BTreeMap::new();
                entries.insert("entries".into(), serde_json::json!(cached));
                entries.insert("count".into(), serde_json::json!(cached.len()));
                Ok(S2Response::NamespaceRead(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Public,
                    backend: "s2/wol-cache".into(),
                    value: NamespaceValue::Subtree { entries },
                }))
            }
            _ => unreachable!(),
        }
    }

    fn execute_session_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let overview = self
            .adapter
            .session_overview()
            .map_err(|e| self.enrich_capability_unavailable(e))?;

        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.session")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);

        if path.canonical == "system.session" {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert(
                "active_count".into(),
                serde_json::json!(overview.active_count),
            );
            entries.insert(
                "primary_user".into(),
                serde_json::json!(overview.primary_user),
            );
            entries.insert(
                "uptime_secs".into(),
                serde_json::json!(overview.uptime_secs),
            );
            entries.insert(
                "uptime_human".into(),
                serde_json::json!(overview.uptime_secs.map(s2_spec::format_uptime_compact)),
            );
            entries.insert(
                "started_at_ms".into(),
                serde_json::json!(overview.started_at_ms),
            );
            entries.insert("locked".into(), serde_json::json!(overview.locked));
            entries.insert(
                "lock_supported".into(),
                serde_json::json!(overview.lock_supported),
            );
            entries.insert("sessions".into(), serde_json::json!(overview.sessions));
            Ok(S2Response::NamespaceRead(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            }))
        } else {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert("active".into(), serde_json::json!(overview.active_count > 0));
            entries.insert(
                "active_count".into(),
                serde_json::json!(overview.active_count),
            );
            entries.insert("user".into(), serde_json::json!(overview.primary_user));
            entries.insert("uptime_secs".into(), serde_json::json!(overview.uptime_secs));
            entries.insert(
                "uptime_human".into(),
                serde_json::json!(overview.uptime_secs.map(s2_spec::format_uptime_compact)),
            );
            entries.insert(
                "started_at_ms".into(),
                serde_json::json!(overview.started_at_ms),
            );
            entries.insert("locked".into(), serde_json::json!(overview.locked));
            Ok(S2Response::NamespaceRead(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            }))
        }
    }

    fn execute_substrate_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let info = self.substrate_info();
        let backend = self.adapter.info().adapter_id;
        if path.canonical == "system.substrate" {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert("version".into(), serde_json::json!(info.version));
            entries.insert("pid".into(), serde_json::json!(info.pid));
            entries.insert("uptime_secs".into(), serde_json::json!(info.uptime_secs));
            entries.insert(
                "uptime_human".into(),
                serde_json::json!(s2_spec::format_uptime_compact(info.uptime_secs)),
            );
            entries.insert("started_at_ms".into(), serde_json::json!(info.started_at_ms));
            entries.insert(
                "init_supervisor".into(),
                serde_json::json!(info.init_supervisor),
            );
            entries.insert("binary_path".into(), serde_json::json!(info.binary_path));
            entries.insert(
                "restart_supported".into(),
                serde_json::json!(info.restart_supported),
            );
            entries.insert("elevation".into(), serde_json::json!(info.elevation));
            entries.insert("caller_user".into(), serde_json::json!(info.caller_user));
            Ok(S2Response::NamespaceRead(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            }))
        } else {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert("uptime_secs".into(), serde_json::json!(info.uptime_secs));
            entries.insert(
                "uptime_human".into(),
                serde_json::json!(s2_spec::format_uptime_compact(info.uptime_secs)),
            );
            entries.insert("started_at_ms".into(), serde_json::json!(info.started_at_ms));
            entries.insert("pid".into(), serde_json::json!(info.pid));
            entries.insert("version".into(), serde_json::json!(info.version));
            Ok(S2Response::NamespaceRead(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            }))
        }
    }

    fn execute_console_read(
        &self,
        path: &NamespacePath,
        vt_key: Option<&str>,
        mime_hint: Option<&str>,
        output_format: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        let screen = self
            .adapter
            .namespace_console_screen(vt_key)
            .map_err(|e| self.enrich_capability_unavailable(e))?;

        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.console")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);

        let norm_hint = mime_hint
            .map(|m| m.split(';').next().unwrap_or(m).trim().to_ascii_lowercase());

        let value = if output_format == Some(S2OutputFormat::ImagePng)
            || norm_hint.as_deref() == Some("image/png")
        {
            let (w, h, rgb) = s2_spec::rasterize_console_rgb(&screen);
            let png = crate::display::encode_png_deflate_rgb(w, h, &rgb);
            let bytes = png.len() as u64;
            NamespaceValue::Blob {
                mime: "image/png".into(),
                bytes,
                text: None,
                preview: format!(
                    "console {} ({}x{} cells -> {}x{} px PNG)",
                    screen.id, screen.cols, screen.rows, w, h
                ),
                raw_bytes: png,
            }
        } else if output_format == Some(S2OutputFormat::TextAnsi)
            || norm_hint.as_deref() == Some("text/x-ansi")
        {
            let ansi = screen.ansi_text();
            let raw_bytes = ansi.as_bytes().to_vec();
            let bytes = raw_bytes.len() as u64;
            let preview = ansi.lines().next().unwrap_or("").to_owned();
            NamespaceValue::Blob {
                mime: "text/x-ansi; charset=utf-8".into(),
                bytes,
                text: Some(ansi),
                preview,
                raw_bytes,
            }
        } else if output_format == Some(S2OutputFormat::TextPlain)
            || norm_hint.as_deref() == Some("text/plain")
        {
            let plain = screen.plain_text();
            let raw_bytes = plain.as_bytes().to_vec();
            let bytes = raw_bytes.len() as u64;
            let preview = plain.lines().next().unwrap_or("").to_owned();
            NamespaceValue::Blob {
                mime: "text/plain; charset=utf-8".into(),
                bytes,
                text: Some(plain),
                preview,
                raw_bytes,
            }
        } else {
            NamespaceValue::ConsoleScreen(screen)
        };

        Ok(S2Response::NamespaceRead(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            backend,
            value,
        }))
    }

    fn execute_display_capture(
        &self,
        path: &NamespacePath,
        monitor_key: Option<&str>,
        is_preview: bool,
        capture_opts: Option<DisplayCaptureOptions>,
        output_format: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        let mut opts = capture_opts.unwrap_or_else(|| {
            if is_preview {
                DisplayCaptureOptions::preview()
            } else {
                DisplayCaptureOptions::default()
            }
        });
        if let Some(w) = opts.width {
            opts.width = Some(DisplayCaptureOptions::validate_width(w).map_err(|message| {
                S2Error::Parse {
                    message,
                    hint: "Specify width between 32 and 3840 pixels (e.g. `width=320`).".into(),
                }
            })?);
        }

        let raw = self
            .adapter
            .capture_display_screenshot(monitor_key, opts)
            .map_err(|e| self.enrich_capability_unavailable(e))?;

        let (w, h, rgb) = match opts.width {
            Some(target_w) if raw.width > target_w => {
                display::resize_rgb_aspect(&raw.rgb, raw.width, raw.height, target_w)
            }
            _ => (raw.width, raw.height, raw.rgb),
        };
        let sized = RawDisplayImage {
            monitor_id: raw.monitor_id,
            width: w,
            height: h,
            native_width: raw.native_width,
            native_height: raw.native_height,
            rgb,
        };

        let prefer_jpeg = output_format.is_some_and(S2OutputFormat::prefers_jpeg);
        let encode_opts = DisplayCaptureOptions {
            width: None,
            mode: opts.mode,
            compression: opts.compression,
        };
        let encoded =
            display::encode_display_with_ladder(self.adapter.as_ref(), &sized, encode_opts, prefer_jpeg);

        let len = encoded.bytes.len();
        let mode = opts.mode.as_str();
        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.display.capture")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);

        Ok(S2Response::NamespaceRead(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            backend,
            value: NamespaceValue::Blob {
                mime: encoded.mime.clone(),
                bytes: len as u64,
                text: None,
                preview: format!("{} {w}x{h} ({mode}, {len} B, {})", encoded.mime, encoded.encoder),
                raw_bytes: encoded.bytes,
            },
        }))
    }

    fn execute_namespace_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry_run: bool,
    ) -> Result<S2Response, S2Error> {
        self.validate_namespace_ref_arg(path, args)?;
        self.adapter
            .namespace_set(path, args, None, dry_run)
            .map(S2Response::NamespaceReceipt)
            .map_err(|e| self.enrich_capability_unavailable(e))
    }

    fn execute_namespace_run(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry_run: bool,
    ) -> Result<S2Response, S2Error> {
        match path.canonical.as_str() {
            "system.power.reboot" | "system.power.restart" => {
                let delay = s2_spec::parse_power_delay_secs(args).map_err(|message| {
                    S2Error::Parse {
                        message,
                        hint: "Example: `s2 run power.reboot delay=5s --dry-run`.".into(),
                    }
                })?;
                return self
                    .adapter
                    .power_action("reboot", delay, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.power.shutdown" | "system.power.poweroff" => {
                let delay = s2_spec::parse_power_delay_secs(args).map_err(|message| {
                    S2Error::Parse {
                        message,
                        hint: "Example: `s2 run power.shutdown delay=5s --dry-run`.".into(),
                    }
                })?;
                return self
                    .adapter
                    .power_action("shutdown", delay, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.power.suspend" | "system.power.sleep" => {
                let delay = if args.is_empty() {
                    1
                } else {
                    s2_spec::parse_power_delay_secs(args).map_err(|message| S2Error::Parse {
                        message,
                        hint: "Example: `s2 run power.suspend --dry-run`.".into(),
                    })?
                };
                return self
                    .adapter
                    .power_action("suspend", delay, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.power.cancel" => {
                return self
                    .adapter
                    .power_action("cancel", 0, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.power.wake" => {
                return self
                    .execute_power_wake(args, dry_run)
                    .map(S2Response::NamespaceReceipt);
            }
            "system.session.lock" => {
                return self
                    .adapter
                    .session_lock(dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.substrate.restart" => {
                return self
                    .adapter
                    .substrate_restart(dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.packages.refresh" => {
                return self
                    .adapter
                    .package_action("refresh", args, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.packages.upgrade" => {
                return self
                    .adapter
                    .package_action("upgrade", args, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.packages.install" => {
                return self
                    .adapter
                    .package_action("install", args, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.packages.remove" => {
                return self
                    .adapter
                    .package_action("remove", args, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.update.check" => {
                return self
                    .adapter
                    .system_update_check(dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.update.run" => {
                let (scope, auto_reboot) =
                    s2_spec::parse_update_run_args(args).map_err(|message| S2Error::Parse {
                        message,
                        hint: "Example: `s2 run update.run scope=all --dry-run` or `s2 fleet/all run update.run scope=software`.".into(),
                    })?;
                return self
                    .adapter
                    .system_update_run(scope, auto_reboot, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            _ => {}
        }

        self.adapter
            .namespace_run(path, args, dry_run)
            .map(S2Response::NamespaceReceipt)
            .map_err(|e| self.enrich_capability_unavailable(e))
    }

    /// Executes or dry-run plans `system.power.wake <mac-or-cached-hostname>`.
    pub fn execute_power_wake(
        &self,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let raw_target = args
            .first()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| S2Error::Parse {
                message: "missing target for `system.power.wake`".into(),
                hint: "Pass a MAC address (`aa:bb:cc:dd:ee:ff`) or cached fleet hostname (e.g. `s2 run power.wake test-popos --dry-run`).".into(),
            })?;

        let raw_target = raw_target
            .strip_prefix("target=")
            .or_else(|| raw_target.strip_prefix("mac="))
            .unwrap_or(raw_target)
            .trim();

        let (mac_bytes, resolved_host, broadcast_ip) =
            if let Ok(mac) = s2_spec::parse_mac_address(raw_target) {
                let explicit_bcast = args.iter().skip(1).find_map(|a| {
                    a.trim()
                        .strip_prefix("broadcast=")
                        .map(|v| v.trim().to_owned())
                });
                (mac, None, explicit_bcast)
            } else if let Some(entry) = self.wol_cache.lookup_hostname(raw_target) {
                let mac = s2_spec::parse_mac_address(&entry.mac).map_err(|e| {
                    S2Error::Adapter(format!("cached MAC for `{}` is invalid: {e}", entry.hostname))
                })?;
                (mac, Some(entry.hostname), entry.broadcast_ip)
            } else {
                return Err(S2Error::NotFound {
                    domain: "wol_cache".into(),
                    id: raw_target.to_owned(),
                });
            };

        let mac_fmt = s2_spec::format_mac_address(mac_bytes);
        let label = match &resolved_host {
            Some(h) => format!("{h} ({mac_fmt})"),
            None => mac_fmt.clone(),
        };
        let bcast_desc = broadcast_ip
            .as_deref()
            .map(|ip| format!("{ip}:9 + 255.255.255.255:9"))
            .unwrap_or_else(|| "255.255.255.255:9".to_owned());

        if dry_run {
            return Ok(NamespaceReceipt {
                namespace: "system.power.wake".into(),
                verb: "run".into(),
                dry_run: true,
                outcome: "planned_dry_run".into(),
                backend: "s2/wol-udp".into(),
                elevation_required: false,
                elapsed_ms: 0,
                previous: None,
                current: Some(serde_json::json!({
                    "target": label,
                    "mac": mac_fmt,
                    "destinations": bcast_desc,
                })),
                message: format!(
                    "[dry-run] Would broadcast 102-byte Wake-on-LAN magic packet for {label} via UDP {bcast_desc}."
                ),
                native_action: Some(format!("udp-wol-magic {mac_fmt} -> {bcast_desc}")),
                inspect_cmd: Some("s2 get power.wol".into()),
            });
        }

        let destinations = send_wol_magic_packet(mac_bytes, broadcast_ip.as_deref())
            .map_err(S2Error::Adapter)?;

        Ok(NamespaceReceipt {
            namespace: "system.power.wake".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "applied".into(),
            backend: "s2/wol-udp".into(),
            elevation_required: false,
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({
                "target": label,
                "mac": mac_fmt,
                "destinations": destinations,
            })),
            message: format!(
                "Sent 102-byte Wake-on-LAN magic packet for {label} to {}.",
                destinations.join(", ")
            ),
            native_action: Some(format!(
                "udp-wol-magic {mac_fmt} -> {}",
                destinations.join(", ")
            )),
            inspect_cmd: Some("s2 lan".into()),
        })
    }

    fn validate_namespace_ref_arg(
        &self,
        path: &NamespacePath,
        args: &[String],
    ) -> Result<(), S2Error> {
        let Some(target_id) = args.first() else {
            return Ok(());
        };
        let ref_collection: Option<String> = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace.eq_ignore_ascii_case(&path.canonical))
            .and_then(|d| {
                d.value_type
                    .strip_prefix("ref(")
                    .and_then(|s| s.strip_suffix(')'))
                    .map(ToOwned::to_owned)
            });
        let Some(collection) = ref_collection else {
            return Ok(());
        };

        if matches!(
            collection.as_str(),
            "system.audio.devices"
                | "system.audio.devices.playback"
                | "system.audio.devices.recording"
        ) && let Ok(devices) = self.adapter.namespace_audio_devices()
        {
            let matching_dir: Vec<_> = devices
                .into_iter()
                .filter(|d| match collection.as_str() {
                    "system.audio.devices.playback" => d.direction == AudioDirection::Playback,
                    "system.audio.devices.recording" => d.direction == AudioDirection::Recording,
                    _ => true,
                })
                .collect();
            if !matching_dir
                .iter()
                .any(|d| d.id.eq_ignore_ascii_case(target_id))
            {
                let valid: Vec<&str> = matching_dir.iter().map(|d| d.id.as_str()).collect();
                let hint = if valid.is_empty() {
                    format!("No active devices available in `{collection}`.")
                } else {
                    format!(
                        "Valid `{collection}` IDs: {} (inspect with `s2 {collection}`).",
                        valid.join(", ")
                    )
                };
                return Err(S2Error::Query {
                    domain: path.canonical.clone(),
                    message: format!(
                        "unknown reference ID `{target_id}` for `{}`",
                        path.canonical
                    ),
                    hint,
                });
            }
        }
        Ok(())
    }

    fn enrich_capability_unavailable(&self, err: S2Error) -> S2Error {
        let S2Error::CapabilityUnavailable {
            namespace,
            host,
            reason,
            mut siblings,
        } = err
        else {
            return err;
        };

        if siblings.is_empty() {
            let caps = self.adapter.namespace_capabilities();
            let parent_prefix = NamespacePath::parse(&namespace)
                .map(|p| p.parent_prefix())
                .unwrap_or_else(|_| match namespace.rsplit_once('.') {
                    Some((p, _)) => p.to_owned(),
                    None => namespace.clone(),
                });
            let prefix_dot = format!("{parent_prefix}.");

            let mut found: BTreeSet<String> = caps
                .iter()
                .filter(|d| {
                    !d.namespace.eq_ignore_ascii_case(&namespace)
                        && (d.namespace.eq_ignore_ascii_case(&parent_prefix)
                            || d.namespace
                                .to_ascii_lowercase()
                                .starts_with(&prefix_dot.to_ascii_lowercase()))
                })
                .map(|d| d.namespace.clone())
                .collect();

            if found.is_empty() {
                for d in &caps {
                    if let Ok(parsed) = NamespacePath::parse(&d.namespace)
                        && let Some(root) = parsed.top_level_namespace()
                    {
                        found.insert(root);
                    }
                }
            }
            siblings = found.into_iter().collect();
        }

        let resolved_host = if host.trim().is_empty() {
            self.host_label()
        } else {
            host
        };

        S2Error::CapabilityUnavailable {
            namespace,
            host: resolved_host,
            reason,
            siblings,
        }
    }
}

fn fetch_peer_domain_rows<T: serde::de::DeserializeOwned>(
    fleet: &dyn FleetProvider,
    peer: &MachineCard,
    domain: &str,
) -> Result<Vec<T>, (FleetFailureKind, String)> {
    let resp = if fleet.supports_wire_query() {
        let req = VersionedWireQuery::new(domain, None, WireQuery::default(), true);
        fleet.remote_wire_query(peer, &req)?
    } else {
        fleet
            .remote_exec(peer, domain)
            .map_err(|e| (classify_s2_error_for_fleet(&e), e.to_string()))?
    };

    match resp {
        S2Response::QueryResult { rows, .. } => {
            serde_json::from_value(Value::Array(rows)).map_err(|e| {
                (
                    FleetFailureKind::InvalidResponse,
                    format!("failed to decode `{domain}` rows from `{}`: {e}", peer.id),
                )
            })
        }
        other => Err((
            FleetFailureKind::InvalidResponse,
            format!(
                "unexpected `{domain}` response from `{}`: expected QueryResult, got {other:?}",
                peer.id
            ),
        )),
    }
}

/// Parses an optional leading fleet scope keyword (`global`, `scope=global`, `per_host`,
/// `scope=per_host`) from a `lan/<target>` inner command string, defaulting to
/// [`FleetOrderScope::PerHost`].
pub fn parse_fleet_scope_prefix(inner_cmd: &str) -> (FleetOrderScope, &str) {
    let trimmed = inner_cmd.trim();
    if let Some((first, rest)) = split_first_whitespace_token(trimmed) {
        let rest_trimmed = rest.trim_start();
        if !rest_trimmed.is_empty() {
            if first.eq_ignore_ascii_case("global") || first.eq_ignore_ascii_case("scope=global") {
                return (FleetOrderScope::Global, rest_trimmed);
            }
            if first.eq_ignore_ascii_case("per_host")
                || first.eq_ignore_ascii_case("scope=per_host")
            {
                return (FleetOrderScope::PerHost, rest_trimmed);
            }
        }
    }
    (FleetOrderScope::PerHost, trimmed)
}

fn split_first_whitespace_token(s: &str) -> Option<(&str, &str)> {
    let idx = s.find(char::is_whitespace)?;
    Some((&s[..idx], &s[idx..]))
}

fn json_get_path<'a>(val: &'a Value, path: &str) -> Option<&'a Value> {
    if let Some(direct) = val.get(path) {
        return Some(direct);
    }
    let mut current = val;
    for segment in path.split('.') {
        current = current.get(segment)?;
    }
    Some(current)
}

fn compare_json_values(a: Option<&Value>, b: Option<&Value>) -> Ordering {
    match (a, b) {
        (None, None) | (Some(Value::Null), Some(Value::Null)) => Ordering::Equal,
        (None | Some(Value::Null), Some(_)) => Ordering::Less,
        (Some(_), None | Some(Value::Null)) => Ordering::Greater,
        (Some(Value::Bool(x)), Some(Value::Bool(y))) => x.cmp(y),
        (Some(Value::Number(x)), Some(Value::Number(y))) => {
            if let (Some(xi), Some(yi)) = (x.as_i64(), y.as_i64()) {
                xi.cmp(&yi)
            } else if let (Some(xu), Some(yu)) = (x.as_u64(), y.as_u64()) {
                xu.cmp(&yu)
            } else if let (Some(xf), Some(yf)) = (x.as_f64(), y.as_f64()) {
                xf.total_cmp(&yf)
            } else {
                x.to_string().cmp(&y.to_string())
            }
        }
        (Some(Value::String(x)), Some(Value::String(y))) => x.cmp(y),
        (Some(x), Some(y)) => {
            let rank = |v: &Value| -> u8 {
                match v {
                    Value::Null => 0,
                    Value::Bool(_) => 1,
                    Value::Number(_) => 2,
                    Value::String(_) => 3,
                    Value::Array(_) => 4,
                    Value::Object(_) => 5,
                }
            };
            rank(x)
                .cmp(&rank(y))
                .then_with(|| x.to_string().cmp(&y.to_string()))
        }
    }
}

fn compare_rows_by_sorts(
    a_host: &str,
    a_idx: usize,
    a_row: &Value,
    b_host: &str,
    b_idx: usize,
    b_row: &Value,
    sorts: &[WireSort],
) -> Ordering {
    for sort in sorts {
        let av = json_get_path(a_row, &sort.field);
        let bv = json_get_path(b_row, &sort.field);
        let ord = match sort.dir {
            WireSortDir::Asc => compare_json_values(av, bv),
            WireSortDir::Desc => compare_json_values(bv, av),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a_host.cmp(b_host).then_with(|| a_idx.cmp(&b_idx))
}

fn strip_injected_fields(row: &mut Value, injected_fields: &[String]) {
    if let Some(obj) = row.as_object_mut() {
        for field in injected_fields {
            if let Some((head, _)) = field.split_once('.') {
                obj.remove(head);
            }
            obj.remove(field);
        }
    }
}

fn compute_global_fleet_aggregation(
    wire_query: &WireQuery,
    results: &[FleetHostResponse],
    injected_sort_fields: &[String],
) -> FleetAggregation {
    match wire_query.terminal {
        Some(WireTerminal::Count) => {
            let mut total_count: u64 = 0;
            for item in results {
                if let S2Response::ScalarCount { count, .. } = &item.response {
                    total_count = total_count.saturating_add(*count);
                }
            }
            FleetAggregation {
                scope: FleetOrderScope::Global,
                total_rows: 0,
                returned_rows: 0,
                count: Some(total_count),
                exists: None,
                rows: Vec::new(),
            }
        }
        Some(WireTerminal::Exists) => {
            let any_exists = results.iter().any(|item| {
                matches!(item.response, S2Response::ScalarExists { exists: true, .. })
            });
            FleetAggregation {
                scope: FleetOrderScope::Global,
                total_rows: 0,
                returned_rows: 0,
                count: None,
                exists: Some(any_exists),
                rows: Vec::new(),
            }
        }
        None => {
            let mut merged: Vec<(&str, usize, Value)> = Vec::new();
            for item in results {
                if let S2Response::QueryResult { rows, .. } = &item.response {
                    for (idx, row) in rows.iter().enumerate() {
                        merged.push((item.host.as_str(), idx, row.clone()));
                    }
                }
            }
            let total_rows = merged.len();
            if !wire_query.order_by.is_empty() {
                merged.sort_by(|(ha, ia, ra), (hb, ib, rb)| {
                    compare_rows_by_sorts(ha, *ia, ra, hb, *ib, rb, &wire_query.order_by)
                });
            }
            let skip = wire_query.skip.unwrap_or(0);
            let iter = merged.into_iter().skip(skip);
            let mut rows: Vec<Value> = match wire_query.take {
                Some(take) => iter.take(take).map(|(_, _, r)| r).collect(),
                None => iter.map(|(_, _, r)| r).collect(),
            };
            if !injected_sort_fields.is_empty() {
                for row in &mut rows {
                    strip_injected_fields(row, injected_sort_fields);
                }
            }
            let returned_rows = rows.len();
            FleetAggregation {
                scope: FleetOrderScope::Global,
                total_rows,
                returned_rows,
                count: None,
                exists: None,
                rows,
            }
        }
    }
}

fn parse_target_port(target: &str) -> Option<u64> {
    let candidate = target
        .trim()
        .strip_prefix("port:")
        .or_else(|| target.trim().strip_prefix(':'))
        .unwrap_or(target.trim());
    candidate.parse::<u64>().ok().filter(|p| *p > 0 && *p <= 65_535)
}

fn extract_prefix_candidate(target: &str) -> Option<String> {
    let trimmed = target.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("").trim();
    if let Some((first_label, _)) = host.split_once('.')
        && !first_label.is_empty()
        && first_label.chars().any(|c| c.is_ascii_alphabetic())
    {
        return Some(first_label.to_ascii_lowercase());
    }
    None
}

fn extract_port_from_upstream(upstream: &str) -> Option<u64> {
    let mut s = upstream.trim();
    if s.is_empty() {
        return None;
    }
    if let Some((_, rest)) = s.split_once("://") {
        s = rest;
    }
    if let Some((authority, _)) = s.split_once(['/', '?', '#']) {
        s = authority;
    }
    if let Some((_, host_port)) = s.rsplit_once('@') {
        s = host_port;
    }
    if let Some(after_bracket) = s.strip_prefix('[') {
        let (_, port_part) = after_bracket.split_once("]:")?;
        return port_part.trim().parse::<u64>().ok();
    }
    let (_, port_part) = s.rsplit_once(':')?;
    port_part.trim().parse::<u64>().ok()
}

fn collect_ports_from_koi_json(val: &Value, ports: &mut BTreeSet<u64>) {
    if let Some(port) = val.get("port").and_then(Value::as_u64)
        && port > 0
        && port <= 65_535
    {
        ports.insert(port);
    }
    if let Some(upstream) = val.get("upstream").and_then(Value::as_str)
        && let Some(port) = extract_port_from_upstream(upstream)
    {
        ports.insert(port);
    }
    if let Some(routes) = val.get("routes").and_then(Value::as_array) {
        for r in routes {
            collect_ports_from_koi_json(r, ports);
        }
    }
}

fn normalize_explain_status(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ok" | "healthy" | "pass" | "passed" | "reachable" | "up" => "ok",
        "attention" | "warn" | "warning" | "degraded" | "error" | "fail" | "failed"
        | "unreachable" | "down" => "attention",
        "missing" | "not_found" | "absent" | "none" => "missing",
        _ => "unknown",
    }
}

fn infer_status_from_text(text: &str) -> &'static str {
    let low = text.to_ascii_lowercase();
    if low.contains("unreachable")
        || low.contains("fail")
        || low.contains("error")
        || low.contains("attention")
        || low.contains("degraded")
    {
        "attention"
    } else if low.contains("not found") || low.contains("missing") {
        "missing"
    } else if low.contains("healthy") || low.contains("reachable") || low.contains("ok") {
        "ok"
    } else {
        "unknown"
    }
}

fn push_unique_term(terms: &mut Vec<String>, term: &str) {
    let t = term.trim();
    if !t.is_empty() && !terms.iter().any(|existing| existing == t) {
        terms.push(t.to_owned());
    }
}

fn push_unique_cmd(cmds: &mut Vec<String>, cmd: String) {
    if !cmd.trim().is_empty() && !cmds.contains(&cmd) {
        cmds.push(cmd);
    }
}

fn matches_any_term(haystack: &str, terms: &[String]) -> bool {
    if haystack.trim().is_empty() {
        return false;
    }
    let h = haystack.to_ascii_lowercase();
    let h_stem = h.strip_suffix(".exe").unwrap_or(&h);
    terms.iter().any(|term| {
        let t_stem = term.strip_suffix(".exe").unwrap_or(term.as_str());
        !t_stem.is_empty() && (h.contains(t_stem) || h_stem == t_stem)
    })
}

fn is_horizontal_runtime_service(
    service_id: &str,
    display_name: Option<&str>,
    binary_path: Option<&str>,
) -> bool {
    let id_low = service_id.to_ascii_lowercase();
    let matches_token = |hay: &str| {
        hay.contains("docker")
            || hay.contains("podman")
            || hay.contains("containerd")
            || hay.contains("w3svc")
            || hay.contains("nginx")
            || hay.contains("caddy")
    };
    let matches_short_name = |name: &str| {
        matches!(name, "koi" | "koid" | "s2" | "s2d")
            || name.starts_with("koi-")
            || name.starts_with("koi_")
            || name.starts_with("s2-")
            || name.starts_with("s2_")
    };
    if matches_token(&id_low) || matches_short_name(&id_low) {
        return true;
    }
    if let Some(disp) = display_name {
        let d_low = disp.to_ascii_lowercase();
        if matches_token(&d_low) {
            return true;
        }
    }
    if let Some(bin) = binary_path {
        let b_low = bin.to_ascii_lowercase();
        if matches_token(&b_low) {
            return true;
        }
    }
    false
}

fn finish_wire_query<T: Queryable>(
    domain: CanonicalDomain,
    archetype: Archetype,
    rows: &[T],
    query: WireQuery,
    details: bool,
) -> Result<S2Response, S2Error> {
    let schema = schema_for_domain(domain).unwrap_or_else(T::schema);
    finish_typed_wire_query(domain.name(), archetype.as_str(), schema, rows, query, details)
}

fn finish_typed_wire_query<T: Queryable>(
    domain_name: &str,
    archetype_label: &str,
    schema: &'static Schema,
    rows: &[T],
    query: WireQuery,
    details: bool,
) -> Result<S2Response, S2Error> {
    let total_unfiltered = rows.len();
    let wire_resp = query
        .answer_sync(rows, None, DEFAULT_WIRE_LIMITS)
        .map_err(|e| map_schema_wire_error(schema, domain_name, e))?;

    match wire_resp {
        WireResponse::Rows(out_rows) => Ok(S2Response::QueryResult {
            domain: domain_name.to_owned(),
            archetype: archetype_label.to_owned(),
            count: out_rows.len(),
            total_unfiltered,
            rows: out_rows,
            details,
            applied_wire_query: query,
        }),
        WireResponse::Count(count) => Ok(S2Response::ScalarCount {
            domain: domain_name.to_owned(),
            count,
        }),
        WireResponse::Exists(exists) => Ok(S2Response::ScalarExists {
            domain: domain_name.to_owned(),
            exists,
        }),
        WireResponse::Summary(map) => Ok(S2Response::QueryResult {
            domain: domain_name.to_owned(),
            archetype: archetype_label.to_owned(),
            count: 1,
            total_unfiltered,
            rows: vec![Value::Object(map)],
            details,
            applied_wire_query: query,
        }),
        WireResponse::Groups(out_rows) => Ok(S2Response::QueryResult {
            domain: domain_name.to_owned(),
            archetype: archetype_label.to_owned(),
            count: out_rows.len(),
            total_unfiltered,
            rows: out_rows,
            details,
            applied_wire_query: query,
        }),
    }
}

fn map_schema_wire_error<E: std::fmt::Display>(
    schema: &'static Schema,
    domain_label: &str,
    err: WireExecError<E>,
) -> S2Error {
    match err {
        WireExecError::Wire(we) => {
            let hint = match &we {
                WireError::UnknownField(_) => {
                    format!(
                        "Valid fields for `{domain_label}`: {}",
                        valid_fields_hint(schema)
                    )
                }
                _ => format!("Run `s2 describe {domain_label}` to inspect field types and enum values."),
            };
            S2Error::Query {
                domain: domain_label.to_owned(),
                message: we.to_string(),
                hint,
            }
        }
        WireExecError::Source(se) => S2Error::Query {
            domain: domain_label.to_owned(),
            message: se.to_string(),
            hint: format!("Run `s2 describe {domain_label}` for supported query syntax."),
        },
    }
}

fn map_wire_error<E: std::fmt::Display>(
    domain: CanonicalDomain,
    domain_label: &str,
    err: WireExecError<E>,
) -> S2Error {
    match err {
        WireExecError::Wire(we) => {
            let hint = match &we {
                WireError::UnknownField(_) => {
                    if let Some(schema) = schema_for_domain(domain) {
                        format!("Valid fields for `{domain_label}`: {}", valid_fields_hint(schema))
                    } else {
                        format!("Run `s2 describe {}` for valid fields.", domain.name())
                    }
                }
                _ => format!("Run `s2 describe {}` to inspect field types and enum values.", domain.name()),
            };
            S2Error::Query {
                domain: domain_label.to_owned(),
                message: we.to_string(),
                hint,
            }
        }
        WireExecError::Source(se) => S2Error::Query {
            domain: domain_label.to_owned(),
            message: se.to_string(),
            hint: format!("Run `s2 describe {}` for supported query syntax.", domain.name()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use s2_spec::{
        BusFamily, DeviceClass, DeviceExport, DeviceRecord, MemoryPool, MetricSample, PortForm,
        ProcessRecord, RawDeviceAtom, RawServiceAtom, ServiceExposure, ServiceKind, ServiceRecord,
        ServiceRecoveryAction, ServiceStartMode, ServiceStatus, ServiceVerb, SocketBinding,
        StorageVolume, StreamEventKind,
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn fixture_engine() -> Arc<S2Engine> {
        Arc::new(S2Engine::new(Arc::new(FixtureAdapter)))
    }

    #[test]
    fn cold_discovery_help_describe_and_ask() {
        let engine = fixture_engine();

        // help (empty, help, --help, -h)
        for cmd in ["", "help", "--help", "-h"] {
            let resp = engine.execute_str(cmd).unwrap();
            match resp {
                S2Response::Help(guide) => {
                    assert_eq!(guide.name, "s2");
                    assert!(guide.domains.contains(&"services".to_owned()));
                    assert!(guide.operators.contains(&"ge".to_owned()));
                }
                other => panic!("expected Help for `{cmd}`, got {other:?}"),
            }
        }

        // describe overview
        let resp = engine.execute_str("describe").unwrap();
        match resp {
            S2Response::DescribeOverview(ov) => {
                assert_eq!(ov.adapter, "fixture/windows-sim");
                assert!(ov.domains.len() >= 9);
            }
            other => panic!("expected DescribeOverview, got {other:?}"),
        }

        // describe devices
        let resp = engine.execute_str("describe devices").unwrap();
        match resp {
            S2Response::DescribeDomain(desc) => {
                assert_eq!(desc.domain, "devices");
                assert!(desc.fields.iter().any(|f| f.name == "port.connector"));
                assert!(desc.fields.iter().any(|f| f.name == "bus.bottlenecked"));
            }
            other => panic!("expected DescribeDomain(devices), got {other:?}"),
        }

        // singular alias `describe service` and suffix `service describe`
        for cmd in ["describe service", "this describe service", "service describe"] {
            let resp = engine.execute_str(cmd).unwrap();
            match resp {
                S2Response::DescribeDomain(desc) => {
                    assert_eq!(desc.domain, "services");
                    assert_eq!(desc.verbs.len(), 5);
                    assert!(desc.sub_collections.iter().any(|s| s.name == "dependencies"));
                }
                other => panic!("expected DescribeDomain(services) for `{cmd}`, got {other:?}"),
            }
        }

        // ask "gpu vram"
        let resp = engine.execute_str(r#"ask "gpu vram""#).unwrap();
        match resp {
            S2Response::Ask(ask) => {
                assert!(ask.cold_inert);
                assert!(!ask.matches.is_empty());
                assert_eq!(ask.matches[0].cli, "s2 memory where medium=vram");
                assert_eq!(
                    ask.matches[0].web,
                    "GET /api/this/memory?q=where%20medium=vram"
                );
            }
            other => panic!("expected Ask response, got {other:?}"),
        }
    }

    #[test]
    fn host_rollup_and_doctor_anomalies() {
        let engine = fixture_engine();

        match engine.execute_str("this").unwrap() {
            S2Response::HostRollup(r) => {
                assert_eq!(r.hostname, "node-zero");
                assert_eq!(r.dram_total_mb, 65_536);
                assert_eq!(r.vram_total_mb, 24_576);
                assert_eq!(r.services_up, 3);
                assert_eq!(r.services_total, 4);
                assert!(r.anomaly_count >= 4);
            }
            other => panic!("expected HostRollup, got {other:?}"),
        }

        match engine.execute_str("this doctor").unwrap() {
            S2Response::Doctor(report) => {
                assert_eq!(report.health, s2_spec::CardHealth::Attention);
                assert!(!report.is_healthy());
                assert!(report.coverage.is_complete());
                assert!(report.anomaly_count >= 4);
                assert!(report.findings.iter().any(|f| f.code == "DEVICE_LINK_FULL_SPEED"));
                assert!(report.findings.iter().any(|f| f.code == "SERVICE_NOT_CRASHED"));
                assert!(report.findings.iter().any(|f| f.code == "SENSITIVE_PORT_EXPOSURE"));
            }
            other => panic!("expected Doctor, got {other:?}"),
        }
    }

    #[test]
    fn shell_native_linq_queries_across_domains() {
        let engine = fixture_engine();

        // 1. Memory having pools + enum + ge operator
        match engine
            .execute_str("this memory having pools where medium=vram and available_mb ge 6144")
            .unwrap()
        {
            S2Response::QueryResult {
                domain, count, rows, ..
            } => {
                assert_eq!(domain, "memory");
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "vram-gpu-0");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 2. Devices nested path + hyphenated enum coercion (`usb-c` -> `usb_c`) + bare boolean field
        match engine
            .execute_str("this devices where port.connector=usb-c and bus.bottlenecked")
            .unwrap()
        {
            S2Response::QueryResult {
                domain, count, rows, ..
            } => {
                assert_eq!(domain, "devices");
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "usb-ssd-1");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 2b. Leaf suffix field resolution (`connector=USB_C` and `bottlenecked`)
        match engine
            .execute_str("this devices where connector=USB_C and bottlenecked")
            .unwrap()
        {
            S2Response::QueryResult { count, rows, .. } => {
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "usb-ssd-1");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 3. Devices cross-domain `having exports where domain=memory`
        match engine
            .execute_str("this devices having exports where domain=memory")
            .unwrap()
        {
            S2Response::QueryResult {
                domain, count, rows, ..
            } => {
                assert_eq!(domain, "devices");
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "gpu-0");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 4. Services filter + orderby + select
        match engine
            .execute_str(
                "this services where status=up orderby id asc select id,category,description",
            )
            .unwrap()
        {
            S2Response::QueryResult {
                domain, count, rows, ..
            } => {
                assert_eq!(domain, "services");
                assert_eq!(count, 3);
                assert_eq!(rows[0]["id"], "Dhcp");
                assert_eq!(rows[1]["id"], "EventLog");
                assert_eq!(rows[2]["id"], "RpcSs");
                assert_eq!(rows[0].as_object().unwrap().len(), 3);
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 5. O(1) point lookup on service
        match engine.execute_str("this service EventLog").unwrap() {
            S2Response::QueryResult {
                domain,
                count,
                rows,
                details,
                ..
            } => {
                assert_eq!(domain, "services");
                assert_eq!(count, 1);
                assert!(details);
                assert_eq!(rows[0]["id"], "EventLog");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 6. Scalar count & exists
        match engine
            .execute_str("this services where status=up count")
            .unwrap()
        {
            S2Response::ScalarCount { domain, count } => {
                assert_eq!(domain, "services");
                assert_eq!(count, 3);
            }
            other => panic!("expected ScalarCount, got {other:?}"),
        }

        match engine
            .execute_str("this devices where bus.bottlenecked exists")
            .unwrap()
        {
            S2Response::ScalarExists { domain, exists } => {
                assert_eq!(domain, "devices");
                assert!(exists);
            }
            other => panic!("expected ScalarExists, got {other:?}"),
        }

        // 7. Process `pid` alias -> `id`
        match engine
            .execute_str("this processes where pid=4242 select pid,name")
            .unwrap()
        {
            S2Response::QueryResult { count, rows, .. } => {
                assert_eq!(count, 1);
                assert_eq!(rows[0]["name"], "s2.exe");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }
    }

    #[test]
    fn service_mutation_dry_run_both_word_orders_and_then_watch_gating() {
        let engine = fixture_engine();

        // `<id> <verb> --dry-run`
        match engine
            .execute_str("this service Spooler restart --dry-run")
            .unwrap()
        {
            S2Response::Mutation(r) => {
                assert_eq!(r.entity_id, "Spooler");
                assert_eq!(r.verb, "restart");
                assert!(r.dry_run);
                assert_eq!(r.outcome, ReceiptOutcome::planned_dry_run);
                assert_eq!(
                    r.native_action,
                    "sc.exe stop Spooler && sc.exe start Spooler"
                );
                assert_eq!(r.inspect_native, "sc.exe qc Spooler");
            }
            other => panic!("expected Mutation, got {other:?}"),
        }

        // `start` and `stop` native_action formatting
        match engine
            .execute_str("this service Spooler start --dry-run")
            .unwrap()
        {
            S2Response::Mutation(r) => {
                assert_eq!(r.native_action, "sc.exe start Spooler");
                assert_eq!(r.inspect_native, "sc.exe qc Spooler");
            }
            other => panic!("expected Mutation, got {other:?}"),
        }
        match engine
            .execute_str("this service Spooler stop --dry-run")
            .unwrap()
        {
            S2Response::Mutation(r) => {
                assert_eq!(r.native_action, "sc.exe stop Spooler");
                assert_eq!(r.inspect_native, "sc.exe qc Spooler");
            }
            other => panic!("expected Mutation, got {other:?}"),
        }

        // `<verb> <id> plan`
        match engine
            .execute_str("this service restart Spooler plan")
            .unwrap()
        {
            S2Response::Mutation(r) => {
                assert_eq!(r.entity_id, "Spooler");
                assert_eq!(r.verb, "restart");
                assert!(r.dry_run);
                assert_eq!(r.outcome, ReceiptOutcome::planned_dry_run);
            }
            other => panic!("expected Mutation, got {other:?}"),
        }

        // `service <id> <verb> --dry-run then watch ...` skips WatchRequired when dry_run
        match engine
            .execute_str(
                "this service Spooler restart --dry-run then watch service Spooler where status=up within 5s",
            )
            .unwrap()
        {
            S2Response::Batch { mode, results } => {
                assert_eq!(mode, BatchMode::Sequential);
                assert_eq!(results.len(), 1);
                assert!(matches!(results[0], S2Response::Mutation(_)));
            }
            other => panic!("expected sequential Batch, got {other:?}"),
        }
    }

    #[test]
    fn helpful_enum_and_unknown_field_errors() {
        let engine = fixture_engine();

        let err = engine
            .execute_str("this services where status=running")
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("up | down"),
            "expected enum variants in error, got: {msg}"
        );

        let err2 = engine
            .execute_str("this services where nonexistent_col=1")
            .unwrap_err();
        let msg2 = err2.to_string();
        assert!(
            msg2.contains("display_name") && msg2.contains("category"),
            "expected valid fields in error, got: {msg2}"
        );
    }

    #[test]
    fn concurrent_also_batch_and_direct_wire_query() {
        let engine = fixture_engine();

        match engine.execute_str("this memory also storage").unwrap() {
            S2Response::Batch { mode, results } => {
                assert_eq!(mode, BatchMode::Concurrent);
                assert_eq!(results.len(), 2);
                assert!(matches!(
                    &results[0],
                    S2Response::QueryResult { domain, .. } if domain == "memory"
                ));
                assert!(matches!(
                    &results[1],
                    S2Response::QueryResult { domain, .. } if domain == "storage"
                ));
            }
            other => panic!("expected concurrent Batch, got {other:?}"),
        }

        // Direct JSON WireQuery execution
        let wq = WireQuery::from_json_value(json!({
            "filter": { "field": "status", "op": "eq", "value": "up" },
            "order_by": [{ "field": "id", "dir": "desc" }],
            "select": ["id", "status"]
        }))
        .unwrap();

        match engine
            .execute_wire_query(CanonicalDomain::Services, wq, None)
            .unwrap()
        {
            S2Response::QueryResult {
                domain, count, rows, ..
            } => {
                assert_eq!(domain, "services");
                assert_eq!(count, 3);
                assert_eq!(rows[0]["id"], "RpcSs");
                assert_eq!(rows[1]["id"], "EventLog");
                assert_eq!(rows[2]["id"], "Dhcp");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn watch_stream_emits_bounded_snapshots_and_honors_within() {
        let engine = fixture_engine();

        let cmd = parse_command_str(
            "this watch services where status=up take 2 within 2s every 50ms",
        )
        .unwrap();
        let spec = match cmd {
            S2Command::Watch(s) => s,
            other => panic!("expected Watch command, got {other:?}"),
        };

        let events: Vec<_> = engine
            .watch(spec)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();

        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|e| e.event == StreamEventKind::snapshot));
        assert_eq!(events[0].seq, 1);
        assert_eq!(events[1].seq, 2);

        // `within` terminates cleanly even when `take` exceeds matching rows
        let spec_short = WatchSpec {
            domain: CanonicalDomain::Memory,
            point_key: None,
            wire_query: WireQuery::default(),
            take: Some(10),
            within: Some(Duration::from_millis(80)),
            interval: Duration::from_millis(25),
            no_initial: false,
            spectrum: None,
            display: None,
            namespace: None,
            console: None,
            pipeline: None,
            output_format: None,
        };
        let mem_events: Vec<_> = engine
            .watch(spec_short)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(mem_events.len(), 3);
        assert!(mem_events.iter().all(|e| e.event == StreamEventKind::snapshot));
    }

    /// Stateful mock adapter verifying live `changed` delta detection & `changed_fields`.
    struct FlappingServiceAdapter {
        polls: AtomicUsize,
    }

    impl PlatformAdapter for FlappingServiceAdapter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }
        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }
        fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
        fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
        fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
        fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
            let tick = self.polls.fetch_add(1, Ordering::SeqCst);
            let status = if tick == 0 {
                ServiceStatus::down
            } else {
                ServiceStatus::up
            };
            let pid = if tick == 0 { None } else { Some(9001) };
            let rec = ServiceRecord::from_atom(RawServiceAtom {
                id: "Spooler".into(),
                display_name: "Print Spooler".into(),
                description: "Spools print jobs.".into(),
                status,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::own_process,
                pid,
                can_stop: status == ServiceStatus::up,
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 1,
                dependents_running: 0,
                working_set_mb: if status == ServiceStatus::up { 12 } else { 0 },
                listening_ports: 0,
                exposure: ServiceExposure::none,
                binary_path: "spoolsv.exe".into(),
                account: "LocalSystem".into(),
                caller_elevated: true,
            });
            if let Some(k) = point_key
                && !rec.id.eq_ignore_ascii_case(k)
            {
                return Ok(Vec::new());
            }
            Ok(vec![rec])
        }
        fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }
        fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
        fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }
        fn service_verb(
            &self,
            id: &str,
            verb: ServiceVerb,
            dry_run: bool,
        ) -> Result<MutationReceipt, S2Error> {
            Ok(MutationReceipt {
                domain: "services".into(),
                entity_id: id.to_owned(),
                verb: verb.as_str().into(),
                dry_run,
                outcome: ReceiptOutcome::converged,
                converged: true,
                backend: "mock".into(),
                elevation_required: false,
                pre_status: "down".into(),
                post_status: "up".into(),
                expected_status: verb.expected_post_state_label().into(),
                elapsed_ms: 5,
                blast_radius_count: 0,
                blast_radius: Vec::new(),
                impact: None,
                horizontal_routes: Vec::new(),
                message: "restarted".into(),
                native_action: match verb {
                    ServiceVerb::start => format!("sc.exe start {id}"),
                    ServiceVerb::stop => format!("sc.exe stop {id}"),
                    ServiceVerb::restart => format!("sc.exe stop {id} && sc.exe start {id}"),
                    ServiceVerb::enable => format!("sc.exe config {id} start= auto"),
                    ServiceVerb::disable => format!("sc.exe config {id} start= disabled"),
                },
                inspect_native: format!("sc.exe qc {id}"),
            })
        }
        fn wait_service_event(&self, _timeout: Duration) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn watch_stream_detects_changed_fields_and_mutate_then_watch_converges() {
        let engine = Arc::new(S2Engine::new(Arc::new(FlappingServiceAdapter {
            polls: AtomicUsize::new(0),
        })));

        // Non-dry-run elevated mutation followed by convergence watch produces Mutation + WatchRequired
        let resp = engine
            .execute_str(
                "this service Spooler restart then watch service Spooler where status=up within 2s every 20ms",
            )
            .unwrap();
        match resp {
            S2Response::Batch { mode, results } => {
                assert_eq!(mode, BatchMode::Sequential);
                assert_eq!(results.len(), 2);
                assert!(matches!(results[0], S2Response::Mutation(_)));
                assert!(matches!(results[1], S2Response::WatchRequired(_)));
            }
            other => panic!("expected Batch with Mutation + WatchRequired, got {other:?}"),
        }

        // Watch with --no-initial detects exact changed_fields when status transitions down -> up
        let spec = WatchSpec {
            domain: CanonicalDomain::Services,
            point_key: Some("Spooler".into()),
            wire_query: WireQuery::default(),
            take: Some(1),
            within: Some(Duration::from_secs(2)),
            interval: Duration::from_millis(20),
            no_initial: true,
            spectrum: None,
            display: None,
            namespace: None,
            console: None,
            pipeline: None,
            output_format: None,
        };
        let events: Vec<_> = engine
            .watch(spec)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, StreamEventKind::changed);
        assert_eq!(events[0].key, "Spooler");
        assert!(events[0].changed_fields.contains(&"status".to_owned()));
        assert!(events[0].changed_fields.contains(&"pid".to_owned()));
    }

    #[test]
    fn where_precedence_parens_string_ops_in_null_and_json_roundtrip() {
        let engine = fixture_engine();

        // Precedence: `or` < `and` < `not` + parens + `in` + `contains` + `isnull`
        match engine
            .execute_str(
                "this services where (id=EventLog or id=Dhcp) and not crashed and description contains log",
            )
            .unwrap()
        {
            S2Response::QueryResult { count, rows, .. } => {
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "EventLog");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        match engine
            .execute_str("this services where status in up,down and pid isnull")
            .unwrap()
        {
            S2Response::QueryResult { count, rows, .. } => {
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "Spooler");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        match engine
            .execute_str("this services where display_name startswith windows and id endswith log")
            .unwrap()
        {
            S2Response::QueryResult { count, rows, .. } => {
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "EventLog");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // Suffix watch form `[this] <domain> watch ...` & duration parsing & `--changes-only` alias
        match parse_command_str(
            "this services watch where status=up select status,pid take 2 within 1m every 500ms --changes-only",
        )
        .unwrap()
        {
            S2Command::Watch(spec) => {
                assert_eq!(spec.domain, CanonicalDomain::Services);
                assert_eq!(spec.take, Some(2));
                assert_eq!(spec.within, Some(Duration::from_secs(60)));
                assert_eq!(spec.interval, Duration::from_millis(500));
                assert!(spec.no_initial);
                assert_eq!(
                    spec.wire_query.select,
                    Some(vec!["status".to_owned(), "pid".to_owned()])
                );
            }
            other => panic!("expected Watch, got {other:?}"),
        }
        match parse_command_str("this watch services changes_only take 1").unwrap() {
            S2Command::Watch(spec) => {
                assert!(spec.point_key.is_none());
                assert!(spec.no_initial);
                assert_eq!(spec.take, Some(1));
            }
            other => panic!("expected Watch, got {other:?}"),
        }

        // S2Response JSON tagging & round-trip check
        let resp = engine.execute_str("this services where status=up take 1").unwrap();
        let val = serde_json::to_value(&resp).unwrap();
        assert_eq!(val["kind"], "query_result");
        let roundtrip: S2Response = serde_json::from_value(val).unwrap();
        assert_eq!(roundtrip, resp);
    }

    #[tokio::test]
    async fn watch_with_select_excluding_id_still_keys_rows() {
        let engine = fixture_engine();
        let cmd = parse_command_str(
            "this watch services where status=up select status,pid take 2 within 2s",
        )
        .unwrap();
        let S2Command::Watch(spec) = cmd else {
            panic!("expected Watch");
        };
        let events: Vec<_> = engine
            .watch(spec)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(events.len(), 2);
        assert!(!events[0].key.is_empty());
        assert!(events[0].row.get("id").is_none());
        assert!(events[0].row.get("status").is_some());
    }

    #[test]
    fn services_having_dependencies_enable_disable_blast_radius_and_enriched_doctor() {
        let engine = fixture_engine();

        // 1. `services having dependencies where target=RpcSs` matches Dhcp + Spooler
        match engine
            .execute_str("this services having dependencies where target=RpcSs orderby id asc")
            .unwrap()
        {
            S2Response::QueryResult {
                domain, count, rows, ..
            } => {
                assert_eq!(domain, "services");
                assert_eq!(count, 2);
                assert_eq!(rows[0]["id"], "Dhcp");
                assert_eq!(rows[1]["id"], "Spooler");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 1b. Combining `having dependencies` with outer `where status=up` and `service` alias
        match engine
            .execute_str("this services having dependencies where target=RpcSs where status=up")
            .unwrap()
        {
            S2Response::QueryResult { count, rows, .. } => {
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "Dhcp");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }
        match engine
            .execute_str("this services having dependencies where service=Spooler")
            .unwrap()
        {
            S2Response::QueryResult { count, rows, .. } => {
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "Spooler");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 2. `enable` and `disable` `--dry-run` in both word orders + `blast_radius` on RpcSs
        match engine
            .execute_str("this service RpcSs disable --dry-run")
            .unwrap()
        {
            S2Response::Mutation(r) => {
                assert_eq!(r.entity_id, "RpcSs");
                assert_eq!(r.verb, "disable");
                assert!(r.dry_run);
                assert_eq!(r.pre_status, "auto");
                assert_eq!(r.expected_status, "disabled");
                assert_eq!(r.native_action, "sc.exe config RpcSs start= disabled");
                assert_eq!(r.blast_radius_count, 2);
                assert_eq!(r.blast_radius, vec!["Dhcp".to_owned(), "Spooler".to_owned()]);
                let impact = r.impact.as_ref().expect("service impact plan");
                assert_eq!(impact.coverage, s2_spec::CoverageState::Available);
                assert!(impact.immediate_confirmed.is_empty());
                assert_eq!(
                    impact.next_boot_confirmed,
                    vec!["Dhcp".to_owned(), "Spooler".to_owned()]
                );
                assert!(r.message.contains("Dhcp"));
                assert!(r.message.contains("Spooler"));
            }
            other => panic!("expected Mutation, got {other:?}"),
        }
        match engine
            .execute_str("this service enable Spooler --dry-run")
            .unwrap()
        {
            S2Response::Mutation(r) => {
                assert_eq!(r.entity_id, "Spooler");
                assert_eq!(r.verb, "enable");
                assert!(r.dry_run);
                assert_eq!(r.expected_status, "auto");
                assert_eq!(r.native_action, "sc.exe config Spooler start= auto");
                assert_eq!(r.blast_radius_count, 0);
                assert!(r.blast_radius.is_empty());
            }
            other => panic!("expected Mutation, got {other:?}"),
        }
        match engine
            .execute_str("this service RpcSs stop --dry-run")
            .unwrap()
        {
            S2Response::Mutation(r) => {
                assert_eq!(r.blast_radius_count, 1);
                assert_eq!(r.blast_radius, vec!["Dhcp".to_owned()]);
                let impact = r.impact.as_ref().expect("service impact plan");
                assert_eq!(impact.coverage, s2_spec::CoverageState::Available);
                assert_eq!(impact.immediate_confirmed, vec!["Dhcp".to_owned()]);
                assert!(impact.next_boot_confirmed.is_empty());
            }
            other => panic!("expected Mutation, got {other:?}"),
        }

        // 3. Devices topology parent_id + net-0 bottleneck + storage exports
        match engine
            .execute_str("this devices where parent_id=disk-ctrl-0")
            .unwrap()
        {
            S2Response::QueryResult { count, rows, .. } => {
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "disk-1");
                assert_eq!(rows[0]["link_detail"], "PCIe Gen4 x4");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }
        match engine
            .execute_str("this devices where bus.bottlenecked orderby id asc")
            .unwrap()
        {
            S2Response::QueryResult { count, rows, .. } => {
                assert_eq!(count, 2);
                assert_eq!(rows[0]["id"], "net-0");
                assert_eq!(rows[0]["link_detail"], "1000 / 2500 Mbps");
                assert_eq!(rows[1]["id"], "usb-ssd-1");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 4. Enriched `evaluate_doctor` includes problem_reason, link_detail, and exit_code_meaning
        let degraded_dev = DeviceRecord::from_atom(RawDeviceAtom {
            id: "bad-dev-0".into(),
            parent_id: None,
            name: "Faulty Thunderbolt Dock".into(),
            class: DeviceClass::usb,
            vendor: "Acme".into(),
            bus_family: BusFamily::usb,
            port_form: PortForm::type_c,
            present_driver: false,
            problem_code: 43,
            speed_mbps: Some(480),
            max_mbps: Some(10_000),
            link_detail: Some("USB 2.0 (480 / 10000 Mbps)".into()),
            vram_mb: None,
            driver_service: None,
            driver_version: None,
            driver_date: None,
            export_target: None,
            native_instance_id: "USB\\VID_0000".into(),
        });
        let svcs = FixtureAdapter.services(None).unwrap();
        let report = evaluate_doctor("node-zero", &[], &[], &[degraded_dev], &[], &svcs);

        let driver_finding = report
            .findings
            .iter()
            .find(|f| f.code == "DEVICE_DRIVER_HEALTHY")
            .expect("expected DEVICE_DRIVER_HEALTHY finding");
        assert!(
            driver_finding
                .summary
                .contains("CM_PROB_FAILED_POST_START: Device reported problems and was stopped"),
            "unexpected summary: {}",
            driver_finding.summary
        );

        let link_finding = report
            .findings
            .iter()
            .find(|f| f.code == "DEVICE_LINK_FULL_SPEED")
            .expect("expected DEVICE_LINK_FULL_SPEED finding");
        assert!(
            link_finding.summary.contains("USB 2.0 (480 / 10000 Mbps)"),
            "unexpected summary: {}",
            link_finding.summary
        );

        let svc_finding = report
            .findings
            .iter()
            .find(|f| f.code == "SERVICE_NOT_CRASHED")
            .expect("expected SERVICE_NOT_CRASHED finding");
        assert!(
            svc_finding.summary.contains("ERROR_PROCESS_ABORTED"),
            "unexpected summary: {}",
            svc_finding.summary
        );
    }

    #[test]
    fn machine_card_gear1_lan_cards_and_gear2_fleet_pruning() {
        let engine = Arc::new(S2Engine::with_fleet(
            Arc::new(FixtureAdapter),
            Arc::new(FixtureFleetProvider),
        ));

        // 1. Local `s2 this card`
        match engine.execute_str("this card").unwrap() {
            S2Response::Card(card) => {
                assert_eq!(card.id, "node-zero");
                assert_eq!(card.os, "windows");
                assert_eq!(card.init, "scm");
                assert_eq!(card.mode, CardMode::Local);
                assert_eq!(card.dram_mb, 65_536);
                assert_eq!(card.vram_mb, 24_576);
                assert_eq!(card.storage_buses, "nvme");
                assert_eq!(card.health, s2_spec::CardHealth::Attention);
                assert!(card.anomalies >= 4);
            }
            other => panic!("expected Card, got {other:?}"),
        }

        // 2. Gear-1 zero-TCP `s2 lan cards where dram_mb lt 8192 count`
        match engine
            .execute_str("lan cards where dram_mb lt 8192 count")
            .unwrap()
        {
            S2Response::ScalarCount { domain, count } => {
                assert_eq!(domain, "lan");
                assert_eq!(count, 1);
            }
            other => panic!("expected ScalarCount, got {other:?}"),
        }

        // 2b. `s2 lan where health=attention` matches `test-01`
        match engine
            .execute_str("lan where health=attention select id,distro,vram_mb")
            .unwrap()
        {
            S2Response::QueryResult {
                domain, count, rows, ..
            } => {
                assert_eq!(domain, "lan");
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "test-01");
                assert_eq!(rows[0]["vram_mb"], 8192);
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 3. Gear-2 capability pruning: `s2 lan/all memory where medium=vram`
        // Must query `leo-desktop-01` & `test-01` and skip `stone-topaz-butte` (vram_mb == 0)
        match engine
            .execute_str("lan/all memory where medium=vram")
            .unwrap()
        {
            S2Response::FleetResult {
                target,
                queried_hosts,
                skipped_hosts,
                failures,
                results,
                ..
            } => {
                assert_eq!(target, "all");
                assert_eq!(queried_hosts, vec!["leo-desktop-01", "test-01"]);
                assert_eq!(skipped_hosts, vec!["stone-topaz-butte"]);
                assert!(failures.is_empty());
                assert_eq!(results.len(), 2);
                assert_eq!(results[0].host, "leo-desktop-01");
                assert_eq!(results[1].host, "test-01");
                match &results[0].response {
                    S2Response::QueryResult { count, rows, .. } => {
                        assert_eq!(*count, 1);
                        assert_eq!(rows[0]["total_mb"], 24_576);
                    }
                    other => panic!("expected QueryResult from peer, got {other:?}"),
                }
            }
            other => panic!("expected FleetResult, got {other:?}"),
        }

        // 4. Gear-2 `s2 lan/all doctor` hits all 3 peers
        match engine.execute_str("lan/all doctor").unwrap() {
            S2Response::FleetResult {
                queried_hosts,
                skipped_hosts,
                failures,
                results,
                ..
            } => {
                assert_eq!(queried_hosts.len(), 3);
                assert!(skipped_hosts.is_empty());
                assert!(failures.is_empty());
                assert_eq!(results.len(), 3);
                let test01 = results.iter().find(|r| r.host == "test-01").unwrap();
                assert!(matches!(
                    &test01.response,
                    S2Response::Doctor(d)
                        if d.health == s2_spec::CardHealth::Attention && d.anomaly_count == 1
                ));
            }
            other => panic!("expected FleetResult, got {other:?}"),
        }

        // 5. Gear-2 targeted peer `s2 lan/test-01 storage` + unknown peer NotFound
        match engine.execute_str("lan/test-01 storage").unwrap() {
            S2Response::FleetResult {
                target,
                queried_hosts,
                results,
                ..
            } => {
                assert_eq!(target, "test-01");
                assert_eq!(queried_hosts, vec!["test-01"]);
                assert_eq!(results.len(), 1);
                assert!(matches!(
                    &results[0].response,
                    S2Response::QueryResult { domain, count: 1, .. } if domain == "storage"
                ));
            }
            other => panic!("expected FleetResult, got {other:?}"),
        }

        let err = engine.execute_str("lan/ghost-box doctor").unwrap_err();
        assert!(matches!(err, S2Error::NotFound { domain, .. } if domain == "lan"));
    }

    #[tokio::test]
    async fn watch_lan_cards_streams_discovered_peers() {
        let engine = Arc::new(S2Engine::with_fleet(
            Arc::new(FixtureAdapter),
            Arc::new(FixtureFleetProvider),
        ));
        let cmd = parse_command_str("watch lan cards where health=attention take 1 within 2s")
            .unwrap();
        let S2Command::Watch(spec) = cmd else {
            panic!("expected Watch");
        };
        assert_eq!(spec.domain, CanonicalDomain::Lan);
        assert!(spec.point_key.is_none());

        let events: Vec<_> = engine
            .watch(spec)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].key, "test-01");
        assert_eq!(events[0].row["distro"], "CachyOS");
    }

    #[test]
    fn host_snapshot_and_diff_end_to_end() {
        let engine = fixture_engine();
        let tmp_path = std::env::temp_dir().join(format!(
            "s2_test_snapshot_{}.json",
            std::process::id()
        ));
        let path_str = tmp_path.to_string_lossy().into_owned();

        // Capture & write snapshot
        let snap = match engine
            .execute_str(&format!("this snapshot \"{path_str}\""))
            .unwrap()
        {
            S2Response::Snapshot { snapshot, saved_to } => {
                assert_eq!(saved_to.as_deref(), Some(path_str.as_str()));
                assert_eq!(snapshot.hostname, "node-zero");
                assert_eq!(snapshot.dram_used_mb, 24_576);
                assert_eq!(snapshot.vram_used_mb, 4_096);
                snapshot
            }
            other => panic!("expected Snapshot, got {other:?}"),
        };

        // Diff against identical baseline is clean
        match engine
            .execute_str(&format!("this diff \"{path_str}\""))
            .unwrap()
        {
            S2Response::Diff(diff) => {
                assert!(diff.clean);
                assert_eq!(diff.dram_delta_mb, 0);
                assert_eq!(diff.vram_delta_mb, 0);
                assert!(diff.sockets_added.is_empty());
                assert!(diff.services_changed.is_empty());
            }
            other => panic!("expected Diff, got {other:?}"),
        }

        // Mutate baseline file slightly to verify drift reporting
        let mut modified = snap;
        modified.dram_used_mb -= 512;
        modified.services.insert("Spooler".into(), "up".into());
        modified.sockets.push("tcp 0.0.0.0:9999 (old-daemon)".into());
        fs::write(&tmp_path, serde_json::to_string_pretty(&modified).unwrap()).unwrap();

        match engine
            .execute_str(&format!("this diff \"{path_str}\""))
            .unwrap()
        {
            S2Response::Diff(diff) => {
                assert!(!diff.clean);
                assert_eq!(diff.dram_delta_mb, 512);
                assert_eq!(diff.sockets_removed, vec!["tcp 0.0.0.0:9999 (old-daemon)"]);
                assert_eq!(diff.services_changed.len(), 1);
                assert_eq!(diff.services_changed[0].id, "Spooler");
                assert_eq!(diff.services_changed[0].before, "up");
                assert_eq!(diff.services_changed[0].after, "down");
            }
            other => panic!("expected Diff, got {other:?}"),
        }

        let _ = fs::remove_file(&tmp_path);
    }

    #[test]
    fn evaluate_doctor_maps_should_vs_must_severities_accurately() {
        use s2_spec::{
            AnomalySeverity, MemoryMedium, RawMemoryPoolAtom, RawSocketAtom,
            RawStorageVolumeAtom, SocketProto, SocketState,
        };

        // 92% memory (#[should]) -> advisory; 96% memory -> critical
        let mems = vec![
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "dram-warn".into(),
                name: "DRAM 92%".into(),
                medium: MemoryMedium::dram,
                adapter: "system".into(),
                total_mb: 1000,
                used_mb: 920,
                available_mb: 80,
            }),
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "dram-crit".into(),
                name: "DRAM 96%".into(),
                medium: MemoryMedium::dram,
                adapter: "system".into(),
                total_mb: 1000,
                used_mb: 960,
                available_mb: 40,
            }),
        ];
        // 93% storage (#[should]) -> advisory; 97% storage -> critical
        let vols = vec![
            StorageVolume::from_atom(RawStorageVolumeAtom {
                id: "d".into(),
                mount: "D:\\".into(),
                label: "Data".into(),
                filesystem: "NTFS".into(),
                bus: BusFamily::nvme,
                removable: false,
                readonly: false,
                total_mb: 1000,
                available_mb: 70,
            }),
            StorageVolume::from_atom(RawStorageVolumeAtom {
                id: "e".into(),
                mount: "E:\\".into(),
                label: "Full".into(),
                filesystem: "NTFS".into(),
                bus: BusFamily::sata,
                removable: false,
                readonly: false,
                total_mb: 1000,
                available_mb: 30,
            }),
        ];
        // Unprivileged exposed socket (pid: None) -> warning + "pid unprivileged"
        let socks = vec![SocketBinding::from_atom(RawSocketAtom {
            protocol: SocketProto::tcp,
            local_addr: "0.0.0.0".into(),
            port: 6379,
            state: SocketState::listen,
            pid: None,
            process_name: "unprivileged".into(),
        })];

        let report = evaluate_doctor("sev-host", &mems, &vols, &[], &socks, &[]);
        assert_eq!(report.anomaly_count, 5);

        let f = |id: &str| {
            report
                .findings
                .iter()
                .find(|x| x.entity_id == id)
                .unwrap_or_else(|| panic!("missing finding for {id}"))
        };
        assert_eq!(f("dram-warn").severity, AnomalySeverity::advisory);
        assert_eq!(f("dram-crit").severity, AnomalySeverity::critical);
        assert_eq!(f("d").severity, AnomalySeverity::advisory);
        assert_eq!(f("e").severity, AnomalySeverity::critical);
        let sock_f = f("tcp-0.0.0.0:6379-unpriv");
        assert_eq!(sock_f.severity, AnomalySeverity::warning);
        assert!(sock_f.summary.contains("pid unprivileged"));
    }

    #[test]
    fn ask_resolves_card_lan_fleet_snapshot_and_diff_intents() {
        let engine = fixture_engine();

        let lan_ram = engine.ask("how many machines have less than 8gb ram");
        assert_eq!(lan_ram.matches[0].domain, "lan");
        assert!(lan_ram.matches[0].cli.contains("lan cards"));

        let card_q = engine.ask("machine card identity");
        assert_eq!(card_q.matches[0].cli, "s2 card");

        let fleet_doc = engine.ask("run doctor audit across all lan fleet peers");
        assert_eq!(fleet_doc.matches[0].cli, "s2 lan/all doctor");

        let snap_q = engine.ask("save host baseline snapshot");
        assert_eq!(snap_q.matches[0].cli, "s2 snapshot baseline.json");

        let diff_q = engine.ask("compare drift diff against baseline");
        assert_eq!(diff_q.matches[0].cli, "s2 diff baseline.json");
    }

    #[test]
    fn implicit_and_explicit_this_parse_and_execute_identically() {
        let engine = fixture_engine();

        // Parser equivalence: clean `this`-free form vs backwards-compatible explicit `this <cmd>`
        let pairs = [
            ("card", "this card"),
            ("doctor", "this doctor"),
            ("memory", "this memory"),
            ("snapshot baseline.json", "this snapshot baseline.json"),
            ("diff baseline.json", "this diff baseline.json"),
            (
                "devices where bus.bottlenecked",
                "this devices where bus.bottlenecked",
            ),
            (
                "services having dependencies where target=RpcSs",
                "this services having dependencies where target=RpcSs",
            ),
            (
                "service RpcSs stop --dry-run",
                "this service RpcSs stop --dry-run",
            ),
            (
                "watch services where status=up take 2 within 3s",
                "this watch services where status=up take 2 within 3s",
            ),
            ("memory also storage", "this memory also storage"),
        ];

        for (clean, explicit) in pairs {
            let parsed_clean = parse_command_str(clean)
                .unwrap_or_else(|e| panic!("failed to parse `{clean}`: {e}"));
            let parsed_explicit = parse_command_str(explicit)
                .unwrap_or_else(|e| panic!("failed to parse `{explicit}`: {e}"));
            assert_eq!(
                parsed_clean, parsed_explicit,
                "AST mismatch between `{clean}` and `{explicit}`"
            );
        }

        // Execution equivalence across representative commands
        for (clean, explicit) in [
            ("card", "this card"),
            ("doctor", "this doctor"),
            (
                "services having dependencies where target=RpcSs orderby id asc",
                "this services having dependencies where target=RpcSs orderby id asc",
            ),
            (
                "devices where bus.bottlenecked orderby id asc",
                "this devices where bus.bottlenecked orderby id asc",
            ),
            (
                "service RpcSs stop --dry-run",
                "this service RpcSs stop --dry-run",
            ),
        ] {
            let mut resp_clean = engine.execute_str(clean).unwrap();
            let mut resp_explicit = engine.execute_str(explicit).unwrap();
            for resp in [&mut resp_clean, &mut resp_explicit] {
                if let S2Response::Doctor(doc) = resp {
                    doc.coverage.observed_at_ms = 0;
                    for s in &mut doc.coverage.sources {
                        s.observed_at_ms = 0;
                    }
                }
            }
            assert_eq!(
                resp_clean, resp_explicit,
                "response mismatch between `{clean}` and `{explicit}`"
            );
        }

        // Bare `this` still executes host rollup
        assert!(matches!(
            engine.execute_str("this").unwrap(),
            S2Response::HostRollup(_)
        ));
    }

    struct MockKoiFleetProvider {
        summary: KoiSpaceSummary,
        explain_payload: Option<Value>,
    }

    impl FleetProvider for MockKoiFleetProvider {
        fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
            Ok(FixtureFleetProvider::sample_cards())
        }

        fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
            FixtureFleetProvider.remote_exec(peer, cmd)
        }

        fn koi_space_summary(&self) -> Option<KoiSpaceSummary> {
            Some(self.summary.clone())
        }

        fn koi_explain(&self, _target: &str) -> Option<Value> {
            self.explain_payload.clone()
        }
    }

    struct SocketServiceAdapter;

    impl PlatformAdapter for SocketServiceAdapter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }
        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }
        fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
        fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
        fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
        fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
            use s2_spec::{
                RawServiceAtom, ServiceExposure, ServiceKind, ServiceRecoveryAction,
                ServiceStartMode,
            };
            let mut rows = FixtureAdapter.services(None)?;
            rows.push(ServiceRecord::from_atom(RawServiceAtom {
                id: "docker".into(),
                display_name: "Docker Engine".into(),
                description: "Container runtime daemon".into(),
                status: ServiceStatus::up,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::own_process,
                pid: Some(5001),
                can_stop: true,
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 0,
                dependents_running: 0,
                working_set_mb: 120,
                listening_ports: 0,
                exposure: ServiceExposure::none,
                binary_path: "dockerd.exe".into(),
                account: "LocalSystem".into(),
                caller_elevated: false,
            }));
            rows.push(ServiceRecord::from_atom(RawServiceAtom {
                id: "my-api".into(),
                display_name: "Custom API Service".into(),
                description: "Internal HTTP API".into(),
                status: ServiceStatus::up,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::own_process,
                pid: Some(4242),
                can_stop: true,
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 0,
                dependents_running: 0,
                working_set_mb: 64,
                listening_ports: 1,
                exposure: ServiceExposure::loopback,
                binary_path: "C:\\apps\\my-api.exe".into(),
                account: "LocalSystem".into(),
                caller_elevated: false,
            }));
            if let Some(k) = point_key {
                rows.retain(|r| r.id.eq_ignore_ascii_case(k));
            }
            Ok(rows)
        }
        fn service_dependencies(&self) -> Result<Vec<s2_spec::ServiceDependency>, S2Error> {
            FixtureAdapter.service_dependencies()
        }
        fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }
        fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
        fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }
        fn service_verb(
            &self,
            id: &str,
            verb: ServiceVerb,
            dry_run: bool,
        ) -> Result<MutationReceipt, S2Error> {
            let svcs = self.services(Some(id))?;
            let Some(svc) = svcs.first() else {
                return Err(S2Error::NotFound {
                    domain: "services".into(),
                    id: id.to_owned(),
                });
            };
            Ok(MutationReceipt {
                domain: "services".into(),
                entity_id: svc.id.clone(),
                verb: verb.as_str().into(),
                dry_run,
                outcome: ReceiptOutcome::planned_dry_run,
                converged: false,
                backend: "mock/scm".into(),
                elevation_required: true,
                pre_status: format!("{:?}", svc.status),
                post_status: format!("{:?}", svc.status),
                expected_status: verb.expected_post_state_label().into(),
                elapsed_ms: 0,
                blast_radius_count: 0,
                blast_radius: Vec::new(),
                impact: None,
                horizontal_routes: Vec::new(),
                message: "dry-run".into(),
                native_action: format!("sc.exe {} {}", verb.as_str(), svc.id),
                inspect_native: format!("sc.exe qc {}", svc.id),
            })
        }
    }

    #[test]
    fn lan_cards_filter_by_card_trust_and_ask_intents() {
        let engine = S2Engine::with_fleet(
            Arc::new(FixtureAdapter),
            Arc::new(FixtureFleetProvider),
        );

        match engine
            .execute_str("lan cards where trust=verified orderby id asc")
            .unwrap()
        {
            S2Response::QueryResult {
                domain, count, rows, ..
            } => {
                assert_eq!(domain, "lan");
                assert_eq!(count, 2);
                assert_eq!(rows[0]["id"], "leo-desktop-01");
                assert_eq!(rows[0]["trust"], "verified");
                assert_eq!(rows[0]["https_url"], "https://s2.leo-desktop-01.internal");
                assert_eq!(rows[1]["id"], "test-01");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        match engine
            .execute_str("lan cards where trust=ambient")
            .unwrap()
        {
            S2Response::QueryResult { count, rows, .. } => {
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "stone-topaz-butte");
                assert_eq!(rows[0]["trust"], "ambient");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // Cold `ask` intents for explain & verified LAN cards
        let explain_ask = engine.ask("why is jellyfin unreachable explain trace");
        assert_eq!(explain_ask.matches[0].cli, "s2 explain <target>");

        let verified_ask = engine.ask("list cryptographically verified certmesh lan machines");
        assert_eq!(
            verified_ask.matches[0].cli,
            "s2 lan cards where trust=verified"
        );
    }

    #[test]
    fn explain_standalone_and_parse_errors() {
        let engine = fixture_engine();

        // Missing target yields helpful Usage hint
        let err = parse_command_str("explain").unwrap_err();
        assert!(matches!(
            err,
            S2Error::Parse { ref hint, .. } if hint.contains("Usage: s2 explain <service-or-route>")
        ));
        assert_eq!(
            parse_command_str("explain Spooler").unwrap(),
            parse_command_str("this explain Spooler").unwrap()
        );

        // Standalone Koi summary reports connected=false
        assert!(!engine.koi_space_summary().connected);

        // Local card stays CardTrust::Local without Koi
        match engine.execute_str("card").unwrap() {
            S2Response::Card(card) => {
                assert_eq!(card.trust, s2_spec::CardTrust::Local);
                assert!(card.https_url.is_empty());
            }
            other => panic!("expected Card, got {other:?}"),
        }

        // Vertical-only explain on crashed service `Spooler`
        match engine.execute_str("explain Spooler").unwrap() {
            S2Response::Explain(report) => {
                assert_eq!(report.target, "Spooler");
                assert!(!report.koi_connected);
                assert!(report.verdict.contains("Spooler"));
                assert!(report.steps.iter().any(|s| {
                    s.axis == "horizontal" && s.layer == "koi" && s.status == "unknown"
                }));
                assert!(report.steps.iter().any(|s| {
                    s.axis == "vertical" && s.layer == "s2.services" && s.status == "attention"
                }));
                assert!(report.inspect_cmds.iter().any(|c| c == "s2 service Spooler"));
                assert!(report.inspect_cmds.iter().any(|c| c == "s2 doctor"));
            }
            other => panic!("expected Explain, got {other:?}"),
        }
    }

    #[test]
    fn explain_and_card_and_mutation_blast_radius_with_koi_connected() {
        let koi_summary = KoiSpaceSummary {
            connected: true,
            koi_url: "http://127.0.0.1:5641".into(),
            koi_version: "0.4.0".into(),
            space_name: "home-lab".into(),
            suffix: "internal".into(),
            machine_name: "node-zero".into(),
            s2_https_url: Some("https://s2.node-zero.internal".into()),
            verified_machines: vec!["node-zero".into(), "leo-desktop-01".into()],
            uninstrumented_machines: Vec::new(),
            local_routes: vec![
                KoiRouteInfo {
                    prefix: "substrate".into(),
                    fqdn: "substrate.node-zero.internal".into(),
                    url: "https://substrate.node-zero.internal".into(),
                    upstream: "http://127.0.0.1:7722".into(),
                    source: "proxy".into(),
                    loopback_only: true,
                },
                KoiRouteInfo {
                    prefix: "ghost-app".into(),
                    fqdn: "ghost-app.node-zero.internal".into(),
                    url: "https://ghost-app.node-zero.internal".into(),
                    upstream: "http://127.0.0.1:19999".into(),
                    source: "proxy".into(),
                    loopback_only: false,
                },
            ],
            local_offers_count: 2,
        };

        let mock_fleet = Arc::new(MockKoiFleetProvider {
            summary: koi_summary,
            explain_payload: Some(serde_json::json!({
                "verdict": "DNS and TLS certificate healthy for route",
                "status": "ok",
                "steps": [
                    { "layer": "koi.dns", "status": "ok", "detail": "Resolved via local Koi DNS" },
                    { "layer": "koi.tls", "status": "ok", "detail": "Valid Certmesh leaf cert" }
                ]
            })),
        });

        let engine = S2Engine::with_fleet(Arc::new(SocketServiceAdapter), mock_fleet);

        // 1. Local card enriched to Verified + s2_https_url
        match engine.execute_str("card").unwrap() {
            S2Response::Card(card) => {
                assert_eq!(card.trust, s2_spec::CardTrust::Verified);
                assert_eq!(card.https_url, "https://s2.node-zero.internal");
            }
            other => panic!("expected Card, got {other:?}"),
        }

        // 2. Full-stack explain correlates Koi route `substrate` -> upstream port 7722 -> `s2.exe` socket & `my-api` service (pid 4242)!
        match engine.execute_str("explain substrate").unwrap() {
            S2Response::Explain(report) => {
                assert!(report.koi_connected);
                assert!(report.steps.iter().any(|s| s.axis == "horizontal" && s.layer == "koi.route"));
                assert!(report.steps.iter().any(|s| s.axis == "horizontal" && s.layer == "koi.dns"));
                assert!(report.steps.iter().any(|s| {
                    s.axis == "vertical" && s.layer == "s2.sockets" && s.detail.contains("7722")
                }));
                assert!(report.steps.iter().any(|s| {
                    s.axis == "vertical" && s.layer == "s2.processes" && s.detail.contains("s2.exe")
                }));
                assert!(report.steps.iter().any(|s| {
                    s.axis == "vertical" && s.layer == "s2.services" && s.detail.contains("my-api")
                }));
                assert!(report.inspect_cmds.iter().any(|c| c == "s2 sockets where port=7722"));
                assert!(report.inspect_cmds.iter().any(|c| c == "s2 service my-api"));
            }
            other => panic!("expected Explain, got {other:?}"),
        }

        // 3. Explain on unreachable route `ghost-app` (upstream port 19999 not listening) reports missing socket & Unreachable verdict
        match engine.execute_str("explain ghost-app").unwrap() {
            S2Response::Explain(report) => {
                assert!(report.koi_connected);
                assert!(report.verdict.starts_with("Unreachable:"));
                assert!(report.steps.iter().any(|s| {
                    s.axis == "vertical" && s.layer == "s2.sockets" && s.status == "missing" && s.detail.contains("19999")
                }));
            }
            other => panic!("expected Explain, got {other:?}"),
        }

        // 4. MutationReceipt.horizontal_routes populated for runtime service (`docker`) -> all local routes
        match engine.execute_str("service docker restart --dry-run").unwrap() {
            S2Response::Mutation(receipt) => {
                assert_eq!(receipt.horizontal_routes.len(), 2);
                assert!(receipt.horizontal_routes.iter().any(|r| r.contains("https://substrate.node-zero.internal")));
                assert!(receipt.horizontal_routes.iter().any(|r| r.contains("https://ghost-app.node-zero.internal")));
            }
            other => panic!("expected Mutation, got {other:?}"),
        }

        // 5. MutationReceipt.horizontal_routes populated via listening socket PID match (`my-api` owns PID 4242 -> port 7722)
        match engine.execute_str("service my-api stop --dry-run").unwrap() {
            S2Response::Mutation(receipt) => {
                assert_eq!(receipt.horizontal_routes.len(), 1);
                assert!(receipt.horizontal_routes[0].contains("https://substrate.node-zero.internal"));
            }
            other => panic!("expected Mutation, got {other:?}"),
        }

        // 6. Unrelated service (`EventLog`) has empty horizontal_routes
        match engine.execute_str("service EventLog restart --dry-run").unwrap() {
            S2Response::Mutation(receipt) => {
                assert!(receipt.horizontal_routes.is_empty());
            }
            other => panic!("expected Mutation, got {other:?}"),
        }
    }

    #[test]
    fn capabilities_linqr_filtering_and_machine_card_namespace_caps() {
        let engine = fixture_engine();

        // Full LinqR query over `capabilities` (and `this capabilities`)
        match engine
            .execute_str("capabilities where namespace startswith system.audio and access=rw select namespace,value_type")
            .unwrap()
        {
            S2Response::QueryResult {
                domain,
                count,
                rows,
                ..
            } => {
                assert_eq!(domain, "capabilities");
                assert_eq!(count, 4);
                let namespaces: Vec<&str> = rows
                    .iter()
                    .filter_map(|r| r.get("namespace").and_then(Value::as_str))
                    .collect();
                assert!(namespaces.contains(&"system.audio.volume"));
                assert!(namespaces.contains(&"system.audio.muted"));
                assert!(namespaces.contains(&"system.audio.device.playback"));
                assert!(namespaces.contains(&"system.audio.device.recording"));
            }
            other => panic!("expected QueryResult for capabilities, got {other:?}"),
        }

        match engine.execute_str("this capabilities where sensitivity=secret count").unwrap() {
            S2Response::ScalarCount { domain, count } => {
                assert_eq!(domain, "capabilities");
                assert_eq!(count, 6);
            }
            other => panic!("expected ScalarCount, got {other:?}"),
        }

        // MachineCard.caps appends deduplicated top-level system.* namespaces within mDNS budget
        match engine.execute_str("card").unwrap() {
            S2Response::Card(card) => {
                assert!(card.caps.contains("system.audio"));
                assert!(card.caps.contains("system.appearance"));
                assert!(card.caps.contains("system.clock"));
                assert!(card.caps.contains("system.clipboard"));
                assert!(card.caps.contains("system.console"));
                assert!(card.caps.contains("system.display"));
                let txt = card.to_mdns_txt();
                let encoded_bytes: usize = txt.iter().map(|(k, v)| 1 + k.len() + 1 + v.len()).sum();
                assert!(
                    encoded_bytes <= 400,
                    "MachineCard mDNS TXT exceeded budget: {encoded_bytes} bytes"
                );
            }
            other => panic!("expected Card, got {other:?}"),
        }
    }

    #[test]
    fn tier0_namespaces_get_set_run_describe_and_collections() {
        let engine = fixture_engine();

        // 1. Subtree + scalar reads (bare moniker, `get`, `this get`)
        match engine.execute_str("audio").unwrap() {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.audio");
                assert_eq!(rep.kind, s2_spec::NamespaceKind::Subtree);
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }
        match engine.execute_str("this get audio.volume").unwrap() {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.audio.volume");
                assert_eq!(rep.value, s2_spec::NamespaceValue::Float { value: 0.72 });
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }

        // 2. Collection LinqR queries including singular `system.audio.device`
        match engine.execute_str("system.audio.device select id,name").unwrap() {
            S2Response::QueryResult {
                domain,
                count,
                rows,
                ..
            } => {
                assert_eq!(domain, "system.audio.devices");
                assert_eq!(count, 5);
                assert!(rows.iter().all(|r| r.get("id").is_some() && r.get("name").is_some()));
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }
        match engine
            .execute_str("get audio.devices.playback where connected select id,volume")
            .unwrap()
        {
            S2Response::QueryResult {
                domain,
                count,
                rows,
                ..
            } => {
                assert_eq!(domain, "system.audio.devices.playback");
                assert_eq!(count, 3);
                assert!(rows.iter().any(|r| r.get("id") == Some(&json!("stereo-mix"))));
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 3. Slash-keyed & bracket-sugar collection item reads and mutations
        match engine
            .execute_str("get audio.devices.playback/stereo-mix.volume")
            .unwrap()
        {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(
                    rep.namespace,
                    "system.audio.devices.playback/stereo-mix.volume"
                );
                assert_eq!(rep.value, s2_spec::NamespaceValue::Float { value: 0.65 });
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }
        match engine
            .execute_str("set audio.devices.playback[stereo-mix].volume 0.45 --dry-run")
            .unwrap()
        {
            S2Response::NamespaceReceipt(rec) => {
                assert_eq!(
                    rec.namespace,
                    "system.audio.devices.playback/stereo-mix.volume"
                );
                assert_eq!(rec.verb, "set");
                assert!(rec.dry_run);
                assert_eq!(rec.outcome, "planned_dry_run");
                assert_eq!(rec.current, Some(json!(0.45)));
            }
            other => panic!("expected NamespaceReceipt, got {other:?}"),
        }

        // 4. Live Ref validation on `system.audio.device.playback`
        let bad_ref = engine
            .execute_str("set audio.device.playback ghost-speaker")
            .unwrap_err();
        match bad_ref {
            S2Error::Query { domain, hint, .. } => {
                assert_eq!(domain, "system.audio.device.playback");
                assert!(hint.contains("speakers-realtek"));
                assert!(hint.contains("stereo-mix"));
            }
            other => panic!("expected Query Ref validation error, got {other:?}"),
        }
        match engine
            .execute_str("this set audio.device.playback stereo-mix --dry-run")
            .unwrap()
        {
            S2Response::NamespaceReceipt(rec) => {
                assert_eq!(rec.namespace, "system.audio.device.playback");
                assert_eq!(rec.current, Some(json!("stereo-mix")));
            }
            other => panic!("expected NamespaceReceipt, got {other:?}"),
        }

        // 5. Appearance wallpaper + fit & shell-safe color normalization
        match engine
            .execute_str("set appearance.background.image foo.jpg cover")
            .unwrap()
        {
            S2Response::NamespaceReceipt(rec) => {
                assert_eq!(rec.namespace, "system.appearance.background.image");
                assert_eq!(rec.outcome, "applied");
                assert_eq!(rec.current, Some(json!({"value": "foo.jpg", "fit": "cover"})));
            }
            other => panic!("expected NamespaceReceipt, got {other:?}"),
        }
        match engine
            .execute_str("set appearance.foreground.color ffffff")
            .unwrap()
        {
            S2Response::NamespaceReceipt(rec) => {
                assert_eq!(rec.namespace, "system.appearance.foreground.color");
                assert_eq!(rec.current, Some(json!("#ffffff")));
            }
            other => panic!("expected NamespaceReceipt, got {other:?}"),
        }

        // 6. Clock action with dry-run & elevation_required
        match engine
            .execute_str("run clock.sync ntp.service.org --dry-run")
            .unwrap()
        {
            S2Response::NamespaceReceipt(rec) => {
                assert_eq!(rec.namespace, "system.clock.sync");
                assert_eq!(rec.verb, "run");
                assert!(rec.dry_run);
                assert!(rec.elevation_required);
                assert_eq!(rec.outcome, "planned_dry_run");
                assert_eq!(
                    rec.current,
                    Some(json!({"ntp.synced": true, "ntp.server": "ntp.service.org"}))
                );
            }
            other => panic!("expected NamespaceReceipt, got {other:?}"),
        }

        // 7. Clipboard MIME collection, MIME-hinted read, blob write, and clear action
        match engine
            .execute_str("clipboard.mime where kind=image select mime,bytes")
            .unwrap()
        {
            S2Response::QueryResult {
                domain,
                count,
                rows,
                ..
            } => {
                assert_eq!(domain, "system.clipboard.mime");
                assert_eq!(count, 1);
                assert_eq!(rows[0].get("mime"), Some(&json!("image/png")));
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }
        match engine.execute_str("get clip image/png").unwrap() {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.clipboard");
                assert_eq!(rep.sensitivity, s2_spec::NamespaceSensitivity::Secret);
                match rep.value {
                    s2_spec::NamespaceValue::Blob {
                        mime,
                        bytes,
                        raw_bytes,
                        ..
                    } => {
                        assert_eq!(mime, "image/png");
                        assert_eq!(bytes, 4096);
                        assert!(!raw_bytes.is_empty());
                    }
                    other => panic!("expected Blob, got {other:?}"),
                }
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }
        let clip_path = NamespacePath::parse("clip").unwrap();
        match engine
            .execute_namespace_set_blob(&clip_path, &[], "image/png", &[1, 2, 3, 4], true)
            .unwrap()
        {
            S2Response::NamespaceReceipt(rec) => {
                assert_eq!(rec.namespace, "system.clipboard");
                assert!(rec.dry_run);
                assert_eq!(rec.current.unwrap().get("mime"), Some(&json!("image/png")));
            }
            other => panic!("expected NamespaceReceipt, got {other:?}"),
        }
        match engine.execute_str("run clipboard.clear").unwrap() {
            S2Response::NamespaceReceipt(rec) => {
                assert_eq!(rec.namespace, "system.clipboard.clear");
                assert_eq!(rec.outcome, "applied");
            }
            other => panic!("expected NamespaceReceipt, got {other:?}"),
        }

        // 8. Cold `describe <ns>` for monikers and full paths
        match engine.execute_str("describe audio").unwrap() {
            S2Response::DescribeNamespace(desc) => {
                assert_eq!(desc.namespace, "system.audio");
                assert_eq!(desc.monikers, "audio");
            }
            other => panic!("expected DescribeNamespace, got {other:?}"),
        }
        match engine
            .execute_str("describe system.appearance.background.image")
            .unwrap()
        {
            S2Response::DescribeNamespace(desc) => {
                assert_eq!(desc.namespace, "system.appearance.background.image");
                assert_eq!(desc.params.len(), 2);
                assert_eq!(desc.params[1].name, "fit");
                assert_eq!(desc.params[1].default.as_deref(), Some("cover"));
            }
            other => panic!("expected DescribeNamespace, got {other:?}"),
        }
    }

    #[test]
    fn capability_unavailable_enriches_siblings_and_fleet_routes_namespaces() {
        let engine = S2Engine::with_fleet(Arc::new(FixtureAdapter), Arc::new(FixtureFleetProvider));

        // Sibling degradation within `system.audio`
        let err = engine.execute_str("get audio.equalizer").unwrap_err();
        match err {
            S2Error::CapabilityUnavailable {
                namespace,
                siblings,
                ..
            } => {
                assert_eq!(namespace, "system.audio.equalizer");
                assert!(siblings.contains(&"system.audio.volume".to_owned()));
                assert!(siblings.contains(&"system.audio.muted".to_owned()));
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        // Unknown member under implemented `system.power` suggests sibling power capabilities
        let err = engine.execute_str("get power.battery").unwrap_err();
        match err {
            S2Error::CapabilityUnavailable {
                namespace,
                siblings,
                ..
            } => {
                assert_eq!(namespace, "system.power.battery");
                assert!(siblings.contains(&"system.power.wol".to_owned()));
                assert!(siblings.contains(&"system.power.reboot".to_owned()));
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        // Unimplemented Wave-2 subsystem (`notify.toast`) falls back to active top-level roots
        let err = engine.execute_str("get notify.toast").unwrap_err();
        match err {
            S2Error::CapabilityUnavailable {
                namespace,
                siblings,
                ..
            } => {
                assert_eq!(namespace, "system.notify.toast");
                assert!(siblings.contains(&"system.audio".to_owned()));
                assert!(siblings.contains(&"system.clock".to_owned()));
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        // Fleet routing for `lan/all get clock` and `lan/test-01 set audio.volume 0.5 --dry-run`
        match engine.execute_str("lan/all get clock").unwrap() {
            S2Response::FleetResult {
                queried_hosts,
                failures,
                results,
                ..
            } => {
                assert_eq!(queried_hosts.len(), 3);
                assert!(failures.is_empty());
                assert_eq!(results.len(), 3);
                assert!(matches!(results[0].response, S2Response::NamespaceRead(_)));
            }
            other => panic!("expected FleetResult, got {other:?}"),
        }
        match engine
            .execute_str("lan/test-01 set audio.volume 0.5 --dry-run")
            .unwrap()
        {
            S2Response::FleetResult {
                queried_hosts,
                failures,
                results,
                ..
            } => {
                assert_eq!(queried_hosts, vec!["test-01"]);
                assert!(failures.is_empty());
                assert!(matches!(
                    results[0].response,
                    S2Response::NamespaceReceipt(_)
                ));
            }
            other => panic!("expected FleetResult, got {other:?}"),
        }

        // Cold `ask` intents cover audio, appearance, clock, clipboard, capabilities, spectrum, policy
        let ask_audio = engine.ask("change microphone playback volume");
        assert!(ask_audio.matches.iter().any(|m| m.cli.contains("audio")));
        let ask_clip = engine.ask("clipboard mime formats");
        assert!(ask_clip.matches.iter().any(|m| m.cli.contains("clipboard")));
        let ask_spec = engine.ask("audio spectrum visualizer frequency bands");
        assert!(ask_spec
            .matches
            .iter()
            .any(|m| m.cli.contains("audio.spectrum")));
        let ask_policy = engine.ask("trust ring capability policy exposure");
        assert!(ask_policy
            .matches
            .iter()
            .any(|m| m.cli.contains("exposure")));
    }

    #[test]
    fn pure_rust_fft_separates_100hz_bass_from_8khz_treble() {
        let sr = 48_000_u32;
        let mut bass_samples = Vec::with_capacity(FFT_SIZE);
        let mut treble_samples = Vec::with_capacity(FFT_SIZE);
        for i in 0..FFT_SIZE {
            let t = (i as f64) / f64::from(sr);
            bass_samples.push((0.85 * (2.0 * std::f64::consts::PI * 100.0 * t).sin()) as f32);
            treble_samples.push((0.85 * (2.0 * std::f64::consts::PI * 8_000.0 * t).sin()) as f32);
        }

        let bass_mags = fft_512_magnitudes(&bass_samples);
        let (b_bass, _b_mid, b_treble, b_centroid) = compute_spectral_summary(&bass_mags, sr);
        assert!(b_bass > 0.80, "expected strong 100Hz bass, got {b_bass}");
        assert!(b_treble < 0.05, "expected near-zero treble for 100Hz sine, got {b_treble}");
        assert!(
            (60..=220).contains(&b_centroid),
            "expected centroid near 100Hz, got {b_centroid}"
        );
        let bass_bands3 = quantize_magnitudes(&bass_mags, sr, 3);
        assert_eq!(bass_bands3.len(), 3);
        assert!(bass_bands3[0] > 0.80 && bass_bands3[2] < 0.05);

        let treble_mags = fft_512_magnitudes(&treble_samples);
        let (t_bass, t_mid, t_treble, t_centroid) = compute_spectral_summary(&treble_mags, sr);
        assert!(t_treble > 0.80, "expected strong 8kHz treble, got {t_treble}");
        assert!(t_bass < 0.05, "expected near-zero bass for 8kHz sine, got {t_bass}");
        assert!(t_mid < 0.05, "expected near-zero mid for 8kHz sine, got {t_mid}");
        assert!(
            (7_200..=8_800).contains(&t_centroid),
            "expected centroid near 8000Hz, got {t_centroid}"
        );
        let treble_bands3 = quantize_magnitudes(&treble_mags, sr, 3);
        assert!(treble_bands3[2] > 0.80 && treble_bands3[0] < 0.05);
    }

    #[test]
    fn beat_detector_triggers_on_onset_and_respects_refractory_cooldown() {
        let mut detector = BeatDetector::new();
        // Quiet ambient floor
        assert!(!detector.update_at(0.03, 0.02, 1000));
        assert!(!detector.update_at(0.04, 0.02, 1033));
        assert!(!detector.update_at(0.03, 0.02, 1066));

        // Sharp bass kick onset -> triggers beat
        assert!(detector.update_at(0.78, 0.42, 1100));

        // Immediate follow-up frames inside ~180ms cooldown must NOT re-trigger
        assert!(!detector.update_at(0.85, 0.45, 1116));
        assert!(!detector.update_at(0.82, 0.44, 1200));

        // Drop back to ambient floor, then another onset after cooldown (>180ms) triggers cleanly
        assert!(!detector.update_at(0.05, 0.03, 1250));
        assert!(!detector.update_at(0.04, 0.03, 1290));
        assert!(detector.update_at(0.80, 0.40, 1340));
    }

    #[test]
    fn spectrum_processor_handles_layouts_downmix_and_all_bin_counts() {
        use s2_spec::{AudioChannelLayout, SpectrumOptions};

        let sr = 48_000_u32;
        // 6-channel (5.1) interleaved chunk: strong 120Hz on FL/LFE, strong 6kHz on FR
        let mut samples_51 = Vec::with_capacity(FFT_SIZE * 6);
        for i in 0..FFT_SIZE {
            let t = (i as f64) / f64::from(sr);
            let fl = (0.8 * (2.0 * std::f64::consts::PI * 120.0 * t).sin()) as f32;
            let fr = (0.8 * (2.0 * std::f64::consts::PI * 6_000.0 * t).sin()) as f32;
            let fc = 0.0_f32;
            let lfe = (0.6 * (2.0 * std::f64::consts::PI * 80.0 * t).sin()) as f32;
            let rl = fl * 0.3;
            let rr = fr * 0.3;
            samples_51.extend_from_slice(&[fl, fr, fc, lfe, rl, rr]);
        }
        let chunk = RawAudioChunk {
            device_id: "hdmi-display".into(),
            sample_rate_hz: sr,
            native_channels: 6,
            samples: samples_51,
        };

        for bins in [3u8, 8, 16, 24, 32] {
            // Mono downmix
            let mut mono_proc = SpectrumProcessor::new(SpectrumOptions {
                layout: AudioChannelLayout::Mono,
                bins,
            });
            let mono = mono_proc.push_chunk_at(&chunk, 1000);
            assert_eq!(mono.layout, "mono");
            assert_eq!(mono.bins, bins);
            assert_eq!(mono.bands.len(), usize::from(bins));
            assert_eq!(mono.channels.len(), 1);
            assert!(mono.channels.contains_key("mono"));
            assert!(mono.rms > 0.05);

            // Stereo downmix from 5.1 preserves L bass vs R treble separation
            let mut stereo_proc = SpectrumProcessor::new(SpectrumOptions {
                layout: AudioChannelLayout::Stereo,
                bins,
            });
            let stereo = stereo_proc.push_chunk_at(&chunk, 1000);
            assert_eq!(stereo.layout, "stereo");
            assert_eq!(stereo.channels.len(), 2);
            let left = stereo.channels.get("left").expect("left channel");
            let right = stereo.channels.get("right").expect("right channel");
            assert_eq!(left.len(), usize::from(bins));
            assert_eq!(right.len(), usize::from(bins));
            let n_bins = usize::from(bins);
            let third = (n_bins / 3).max(1);
            let left_low = left[..third].iter().copied().fold(0.0_f64, f64::max);
            let right_low = right[..third].iter().copied().fold(0.0_f64, f64::max);
            let left_high = left[n_bins - third..]
                .iter()
                .copied()
                .fold(0.0_f64, f64::max);
            let right_high = right[n_bins - third..]
                .iter()
                .copied()
                .fold(0.0_f64, f64::max);
            assert!(
                left_low > right_low + 0.5,
                "expected stronger low bands on left ({left_low}) vs right ({right_low}) for bins={bins}"
            );
            assert!(
                right_high > left_high + 0.5,
                "expected stronger high bands on right ({right_high}) vs left ({left_high}) for bins={bins}"
            );
        }

        // Native 5.1 layout preserves all 6 named surround channels
        let mut s51_proc = SpectrumProcessor::new(SpectrumOptions {
            layout: AudioChannelLayout::Native,
            bins: 16,
        });
        let f51 = s51_proc.push_chunk_at(&chunk, 1000);
        assert_eq!(f51.layout, "5.1");
        assert_eq!(f51.channels.len(), 6);
        for ch in ["fl", "fr", "fc", "lfe", "rl", "rr"] {
            assert_eq!(f51.channels.get(ch).map(Vec::len), Some(16));
        }
    }

    #[test]
    fn audio_tap_hub_shares_single_tap_and_stops_on_last_drop() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        struct CountingAudioAdapter {
            starts: Arc<AtomicUsize>,
            stops: Arc<AtomicUsize>,
        }

        impl PlatformAdapter for CountingAudioAdapter {
            fn info(&self) -> AdapterInfo {
                FixtureAdapter.info()
            }
            fn host_facts(&self) -> Result<HostFacts, S2Error> {
                FixtureAdapter.host_facts()
            }
            fn memory_pools(&self) -> Result<Vec<s2_spec::MemoryPool>, S2Error> {
                FixtureAdapter.memory_pools()
            }
            fn storage_volumes(&self) -> Result<Vec<s2_spec::StorageVolume>, S2Error> {
                FixtureAdapter.storage_volumes()
            }
            fn devices(
                &self,
            ) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
                FixtureAdapter.devices()
            }
            fn services(&self, point_key: Option<&str>) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
                FixtureAdapter.services(point_key)
            }
            fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
                FixtureAdapter.processes()
            }
            fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
                FixtureAdapter.sockets()
            }
            fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
                FixtureAdapter.metrics()
            }
            fn service_verb(
                &self,
                id: &str,
                verb: s2_spec::ServiceVerb,
                dry_run: bool,
            ) -> Result<MutationReceipt, S2Error> {
                FixtureAdapter.service_verb(id, verb, dry_run)
            }
            fn start_audio_capture(
                &self,
                _device_key: Option<&str>,
                _direction: AudioDirection,
                tx: tokio::sync::broadcast::Sender<Arc<RawAudioChunk>>,
                stop: Arc<AtomicBool>,
            ) -> Result<(AudioCaptureInfo, std::thread::JoinHandle<()>), S2Error> {
                self.starts.fetch_add(1, Ordering::SeqCst);
                let stops = Arc::clone(&self.stops);
                let info = AudioCaptureInfo {
                    device_id: "counting-spk".into(),
                    sample_rate_hz: 48_000,
                    native_channels: 2,
                };
                let handle = std::thread::spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        let _ = tx.send(Arc::new(RawAudioChunk {
                            device_id: "counting-spk".into(),
                            sample_rate_hz: 48_000,
                            native_channels: 2,
                            samples: vec![0.1; FFT_SIZE * 2],
                        }));
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    stops.fetch_add(1, Ordering::SeqCst);
                });
                Ok((info, handle))
            }
        }

        let starts = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        let adapter: Arc<dyn PlatformAdapter> = Arc::new(CountingAudioAdapter {
            starts: Arc::clone(&starts),
            stops: Arc::clone(&stops),
        });
        let hub = AudioTapHub::new();

        assert_eq!(hub.active_tap_count(), 0);

        let sub1 = hub.subscribe(&adapter, None, AudioDirection::Playback).unwrap();
        let sub2 = hub.subscribe(&adapter, None, AudioDirection::Playback).unwrap();
        assert_eq!(starts.load(Ordering::SeqCst), 1, "expected ONE shared OS tap");
        assert_eq!(hub.active_tap_count(), 1);
        assert_eq!(sub1.shared_subscriber_count(), 2);

        drop(sub1);
        assert_eq!(stops.load(Ordering::SeqCst), 0, "tap must stay alive while sub2 exists");
        assert_eq!(hub.active_tap_count(), 1);

        drop(sub2);
        assert_eq!(hub.active_tap_count(), 0);
        // Capture thread should observe stop flag and exit promptly
        for _ in 0..40 {
            if stops.load(Ordering::SeqCst) == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            stops.load(Ordering::SeqCst),
            1,
            "capture thread must stop automatically after last subscriber drops"
        );
    }

    #[tokio::test]
    async fn watch_audio_spectrum_end_to_end_and_policy_exposure() {
        use futures_util::StreamExt;
        use s2_spec::AudioChannelLayout;

        let engine = Arc::new(S2Engine::new(Arc::new(FixtureAdapter)));

        // Verify `s2 capabilities` populates live policy exposure & includes system.audio.spectrum
        match engine.execute_str("capabilities").unwrap() {
            S2Response::QueryResult { rows, .. } => {
                let spec_row = rows
                    .iter()
                    .find(|r| r["namespace"] == "system.audio.spectrum")
                    .expect("system.audio.spectrum capability row");
                assert_eq!(spec_row["kind"], "stream");
                assert_eq!(spec_row["exposure"], "stream:mesh");

                let clip_row = rows
                    .iter()
                    .find(|r| r["namespace"] == "system.clipboard")
                    .expect("system.clipboard capability row");
                assert_eq!(clip_row["exposure"], "r:local w:local");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // Verify S2Engine::check_policy enforcement
        assert!(engine
            .check_policy("system.audio.spectrum", PolicyVerb::Stream, TrustRing::Mesh, false)
            .is_ok());
        assert!(matches!(
            engine.check_policy("system.audio.spectrum", PolicyVerb::Stream, TrustRing::Lan, false),
            Err(S2Error::PolicyDenied(_))
        ));

        // Parse & run end-to-end watch audio.spectrum with bins=8 layout=stereo where rms gt 0.01 take 3 every 20ms
        let cmd = parse_command_str(
            "watch audio.spectrum bins=8 layout=stereo where rms gt 0.01 take 3 every 20ms",
        )
        .unwrap();
        let spec = match cmd {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch command, got {other:?}"),
        };
        let target = spec.spectrum.as_ref().expect("spectrum watch target");
        assert_eq!(target.options.bins, 8);
        assert_eq!(target.options.layout, AudioChannelLayout::Stereo);
        assert_eq!(spec.take, Some(3));

        let mut stream = engine.watch(spec);
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item.unwrap());
        }
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].domain, "system.audio.spectrum");
        assert_eq!(events[0].event, s2_spec::StreamEventKind::snapshot);
        assert_eq!(events[1].event, s2_spec::StreamEventKind::changed);
        for ev in &events {
            assert_eq!(ev.row["bins"], 8);
            assert_eq!(ev.row["layout"], "stereo");
            assert_eq!(ev.row["bands"].as_array().unwrap().len(), 8);
            let ch = ev.row["channels"].as_object().unwrap();
            assert_eq!(ch["left"].as_array().unwrap().len(), 8);
            assert_eq!(ch["right"].as_array().unwrap().len(), 8);
            assert!(ev.row["rms"].as_f64().unwrap() > 0.01);
        }
        drop(stream);
        assert_eq!(engine.audio_tap_hub().active_tap_count(), 0);

        // Verify per-device recording spectrum watch & `select bands,peak,beat` projection
        let rec_cmd = parse_command_str(
            "watch audio.devices.recording/usb-mic-shure.spectrum bins=16 select bands,peak,beat take 2 every 15ms",
        )
        .unwrap();
        let rec_spec = match rec_cmd {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch command, got {other:?}"),
        };
        let rec_target = rec_spec.spectrum.as_ref().unwrap();
        assert_eq!(rec_target.device_key.as_deref(), Some("usb-mic-shure"));
        assert_eq!(rec_target.direction, AudioDirection::Recording);
        assert_eq!(
            rec_target.policy_namespace(),
            "system.audio.devices.recording/usb-mic-shure.spectrum"
        );

        let mut rec_stream = engine.watch(rec_spec);
        let mut rec_events = Vec::new();
        while let Some(item) = rec_stream.next().await {
            rec_events.push(item.unwrap());
        }
        assert_eq!(rec_events.len(), 2);
        let obj = rec_events[0].row.as_object().unwrap();
        assert_eq!(obj.len(), 3);
        assert_eq!(obj["bands"].as_array().unwrap().len(), 16);
        assert!(obj.contains_key("peak"));
        assert!(obj.contains_key("beat"));
    }

    #[tokio::test]
    async fn display_monitors_capture_preview_and_watch_stream_end_to_end() {
        use futures_util::StreamExt;
        use s2_spec::DisplayColorMode;

        let engine = Arc::new(S2Engine::new(Arc::new(FixtureAdapter)));

        // 1. Subtree `display` (and `screen` moniker)
        for cmd in ["get display", "get screen"] {
            match engine.execute_str(cmd).unwrap() {
                S2Response::NamespaceRead(rep) => {
                    assert_eq!(rep.namespace, "system.display");
                    match rep.value {
                        NamespaceValue::Subtree { entries } => {
                            assert_eq!(entries["monitor_count"], 2);
                            assert_eq!(entries["primary"], "mon-1");
                            assert_eq!(entries["resolution"], "1920x1080");
                            assert_eq!(entries["preview_width"], 320);
                        }
                        other => panic!("expected Subtree, got {other:?}"),
                    }
                }
                other => panic!("expected NamespaceRead, got {other:?}"),
            }
        }

        // 2. Collection `display.monitors` with LinqR filtering
        match engine
            .execute_str("get display.monitors where primary select id,width,height,refresh_hz")
            .unwrap()
        {
            S2Response::QueryResult {
                domain,
                count,
                rows,
                ..
            } => {
                assert_eq!(domain, "system.display.monitors");
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "mon-1");
                assert_eq!(rows[0]["width"], 1920);
                assert_eq!(rows[0]["height"], 1080);
                assert_eq!(rows[0]["refresh_hz"], 144);
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 3. `get display.preview` returns valid 320x180 RGB PNG blob
        match engine.execute_str("get display.preview").unwrap() {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.display.preview");
                assert_eq!(rep.sensitivity, NamespaceSensitivity::Secret);
                match rep.value {
                    NamespaceValue::Blob {
                        mime,
                        bytes,
                        text,
                        preview,
                        raw_bytes,
                    } => {
                        assert_eq!(mime, "image/png");
                        assert_eq!(text, None);
                        assert_eq!(bytes, raw_bytes.len() as u64);
                        assert!(preview.starts_with("image/png 320x180 (rgb, "));
                        assert_eq!(&raw_bytes[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
                    }
                    other => panic!("expected Blob, got {other:?}"),
                }
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }

        // 4a. Clean per-monitor slash addressing: `get screen.capture/mon-2 width=160 mode=gray`
        match engine
            .execute_str("get screen.capture/mon-2 width=160 mode=gray")
            .unwrap()
        {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.display.capture/mon-2");
                match rep.value {
                    NamespaceValue::Blob {
                        mime,
                        preview,
                        raw_bytes,
                        ..
                    } => {
                        assert_eq!(mime, "image/png");
                        assert!(preview.starts_with("image/png 160x90 (gray, "));
                        assert_eq!(&raw_bytes[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
                        assert_eq!(raw_bytes[25], 0);
                    }
                    other => panic!("expected Blob, got {other:?}"),
                }
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }

        // 4b. Keyed monitor property: `get display.monitors/mon-2.capture width=160 mode=gray`
        match engine
            .execute_str("get display.monitors/mon-2.capture width=160 mode=gray")
            .unwrap()
        {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.display.monitors/mon-2.capture");
                match rep.value {
                    NamespaceValue::Blob {
                        mime,
                        preview,
                        raw_bytes,
                        ..
                    } => {
                        assert_eq!(mime, "image/png");
                        assert!(preview.starts_with("image/png 160x90 (gray, "));
                        assert_eq!(&raw_bytes[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
                        // IHDR color type at offset 8 (sig) + 4 (len) + 4 (type) + 9 = 25 -> 0 (gray)
                        assert_eq!(raw_bytes[25], 0);
                    }
                    other => panic!("expected Blob, got {other:?}"),
                }
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }

        // 5. `watch screen.capture width=128 mode=gray take 2 every 20ms within 2s`
        let cmd = parse_command_str(
            "watch screen.capture width=128 mode=gray take 2 every 20ms within 2s",
        )
        .unwrap();
        let spec = match cmd {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch command, got {other:?}"),
        };
        let target = spec.display.as_ref().expect("display watch target");
        assert_eq!(target.options.width, Some(128));
        assert_eq!(target.options.mode, DisplayColorMode::Gray);
        assert_eq!(spec.take, Some(2));

        let mut stream = engine.watch(spec);
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item.unwrap());
        }
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].domain, "system.display.capture");
        assert_eq!(events[0].event, s2_spec::StreamEventKind::snapshot);
        assert_eq!(events[1].event, s2_spec::StreamEventKind::changed);
        assert_eq!(events[0].row["width"], 128);
        assert_eq!(events[0].row["height"], 72);
        assert_eq!(events[0].row["mode"], "gray");
        assert_eq!(events[0].row["motion"], 0.0);
        assert!(!events[0].row["data_b64"].as_str().unwrap().is_empty());
        assert!(
            events[1].row["motion"].as_f64().unwrap() > 0.0,
            "consecutive fixture display frames must produce non-zero motion"
        );

        // 6. Select projection omitting data_b64 + where motion filter on `screen.capture/mon-2`
        let sel_spec = parse_display_watch_query_str(
            "screen.capture/mon-2",
            "width=64 where motion gt 0.0 select luma,dominant_color,motion take 1 every 15ms within 2s",
        )
        .unwrap();
        let mut sel_stream = engine.watch(sel_spec);
        let mut sel_events = Vec::new();
        while let Some(item) = sel_stream.next().await {
            sel_events.push(item.unwrap());
        }
        assert_eq!(sel_events.len(), 1);
        assert_eq!(sel_events[0].key, "mon-2");
        let obj = sel_events[0].row.as_object().unwrap();
        assert_eq!(obj.len(), 3);
        assert!(obj.contains_key("luma"));
        assert!(obj.contains_key("dominant_color"));
        assert!(obj.contains_key("motion"));
        assert!(!obj.contains_key("data_b64"));

        // 7. Cold `ask` resolves display intents
        let ask_shot = engine.ask("take a screenshot of my display");
        assert!(ask_shot.matches.iter().any(|m| m.cli.contains("screen.capture")));
        let ask_mon = engine.ask("list connected monitors resolution refresh hz");
        assert!(ask_mon.matches.iter().any(|m| m.cli.contains("display.monitors")));
    }

    #[tokio::test]
    async fn hot_codec_as_format_compression_and_zero_base64_display_raw_stream() {
        use futures_util::StreamExt;
        use s2_spec::DisplayCompression;

        let engine = Arc::new(S2Engine::new(Arc::new(FixtureAdapter)));

        // 1. `as <format>` on DomainQuery
        match parse_command_str("processes take 5 as protobuf").unwrap() {
            S2Command::Query(dq) => {
                assert_eq!(dq.domain, CanonicalDomain::Processes);
                assert_eq!(dq.wire_query.take, Some(5));
                assert_eq!(dq.output_format, Some(S2OutputFormat::Wire(WireFormat::Protobuf)));
            }
            other => panic!("expected Query, got {other:?}"),
        }
        match parse_command_str("services where status=up as ndjson").unwrap() {
            S2Command::Query(dq) => {
                assert_eq!(dq.output_format, Some(S2OutputFormat::Wire(WireFormat::Ndjson)));
            }
            other => panic!("expected Query, got {other:?}"),
        }

        // 2. `compression=` and `as <format>` on NamespaceGet
        match parse_command_str("get display.preview compression=lossy as image/jpeg").unwrap() {
            S2Command::NamespaceGet {
                capture_opts,
                output_format,
                ..
            } => {
                let opts = capture_opts.expect("capture_opts");
                assert_eq!(opts.compression, DisplayCompression::Lossy);
                assert_eq!(output_format, Some(S2OutputFormat::ImageJpeg));
            }
            other => panic!("expected NamespaceGet, got {other:?}"),
        }
        match parse_command_str("get clipboard as image/png").unwrap() {
            S2Command::NamespaceGet {
                mime_hint,
                output_format,
                ..
            } => {
                assert_eq!(mime_hint.as_deref(), Some("image/png"));
                assert_eq!(output_format, Some(S2OutputFormat::ImagePng));
            }
            other => panic!("expected NamespaceGet, got {other:?}"),
        }

        // 3. `compression=` and `as <format>` on WatchSpec (display & audio.spectrum)
        match parse_command_str(
            "watch display.capture width=256 compression=auto every .5s as multipart/x-mixed-replace",
        )
        .unwrap()
        {
            S2Command::Watch(spec) => {
                let target = spec.display.expect("display target");
                assert_eq!(target.options.width, Some(256));
                assert_eq!(target.options.compression, DisplayCompression::Auto);
                assert_eq!(spec.interval, Duration::from_millis(500));
                assert_eq!(
                    spec.output_format,
                    Some(S2OutputFormat::Wire(WireFormat::MultipartMixedReplace))
                );
            }
            other => panic!("expected Watch, got {other:?}"),
        }
        match parse_command_str("watch audio.spectrum bins=32 every 16ms as cbor").unwrap() {
            S2Command::Watch(spec) => {
                let target = spec.spectrum.expect("spectrum target");
                assert_eq!(target.options.bins, 32);
                assert_eq!(spec.interval, Duration::from_millis(16));
                assert_eq!(spec.output_format, Some(S2OutputFormat::Wire(WireFormat::Cbor)));
            }
            other => panic!("expected Watch, got {other:?}"),
        }

        // 4. S2Engine codec descriptor, stats, proto3 schema, and binary wire row encoding
        let desc = engine.codec_descriptor();
        assert!(desc.entities.len() >= 16);
        let stats = engine.codec_stats();
        assert!(stats.entities >= 16);
        assert!(stats.clauses >= 13);

        let proto = engine.proto_schema("processes").unwrap();
        assert!(proto.contains("syntax = \"proto3\";"));
        assert!(proto.contains("message ProcessRecord"));

        let S2Response::QueryResult { rows, .. } =
            engine.execute_str("processes take 3").unwrap()
        else {
            panic!("expected QueryResult");
        };
        let pb_bytes = engine
            .encode_rows_for("processes", &rows, WireFormat::Protobuf)
            .unwrap();
        let cbor_bytes = engine
            .encode_rows_for("processes", &rows, WireFormat::Cbor)
            .unwrap();
        let ndjson_bytes = engine
            .encode_rows_for("processes", &rows, WireFormat::Ndjson)
            .unwrap();
        assert!(!pb_bytes.is_empty());
        assert!(!cbor_bytes.is_empty());
        assert_eq!(ndjson_bytes.iter().filter(|&&b| b == b'\n').count(), rows.len());

        // 5. `get display.preview` (auto -> rust/deflate-png) compresses far smaller than `compression=none` (rust/raw-png)
        let auto_bytes = match engine.execute_str("get display.preview").unwrap() {
            S2Response::NamespaceRead(rep) => match rep.value {
                NamespaceValue::Blob {
                    bytes, preview, ..
                } => {
                    assert!(preview.contains("rust/deflate-png"), "preview: {preview}");
                    bytes
                }
                other => panic!("expected Blob, got {other:?}"),
            },
            other => panic!("expected NamespaceRead, got {other:?}"),
        };
        let raw_bytes = match engine
            .execute_str("get display.preview compression=none")
            .unwrap()
        {
            S2Response::NamespaceRead(rep) => match rep.value {
                NamespaceValue::Blob {
                    bytes, preview, ..
                } => {
                    assert!(preview.contains("rust/raw-png"), "preview: {preview}");
                    bytes
                }
                other => panic!("expected Blob, got {other:?}"),
            },
            other => panic!("expected NamespaceRead, got {other:?}"),
        };
        assert!(
            auto_bytes < raw_bytes,
            "expected deflate PNG ({auto_bytes} B) < raw PNG ({raw_bytes} B)"
        );

        // 6. Zero-Base64 `subscribe_display_raw` with `where motion gt 0.0` + hub auto-shutdown
        let raw_spec = parse_display_watch_query_str(
            "display.capture",
            "width=128 compression=auto where motion gt 0.0 take 1 every 15ms within 2s as multipart/x-mixed-replace",
        )
        .unwrap();
        let mut raw_stream = engine.subscribe_display_raw(raw_spec);
        let mut packets = Vec::new();
        while let Some(item) = raw_stream.next().await {
            packets.push(item.unwrap());
        }
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].frame.encoder, "rust/deflate-png");
        assert!(packets[0].frame.motion > 0.0);
        assert!(
            packets[0].frame.data_b64.is_empty(),
            "subscribe_display_raw must skip Base64 encoding"
        );
        assert!(!packets[0].raw_bytes.is_empty());
        drop(raw_stream);
        assert_eq!(engine.display_capture_hub().active_stream_count(), 0);
    }

    #[test]
    fn parse_watch_command_supports_tier0_namespaces_and_aliases() {
        let cases = [
            ("watch audio.devices", "system.audio.devices", "system.audio.devices"),
            ("watch audio.device", "system.audio.devices", "system.audio.devices"),
            ("watch audio", "system.audio.devices", "system.audio.devices"),
            ("watch system.audio", "system.audio.devices", "system.audio.devices"),
            (
                "watch audio.devices.playback",
                "system.audio.devices.playback",
                "system.audio.devices",
            ),
            (
                "watch audio.devices.recording",
                "system.audio.devices.recording",
                "system.audio.devices",
            ),
            (
                "watch display.monitors",
                "system.display.monitors",
                "system.display.monitors",
            ),
            (
                "watch display.monitor",
                "system.display.monitors",
                "system.display.monitors",
            ),
            (
                "watch displays",
                "system.display.monitors",
                "system.display.monitors",
            ),
            ("watch appearance", "system.appearance", "system.appearance"),
            ("watch clipboard", "system.clipboard", "system.clipboard"),
            (
                "watch clipboard.mime",
                "system.clipboard.mime",
                "system.clipboard",
            ),
            (
                "watch system.clipboard.mime",
                "system.clipboard.mime",
                "system.clipboard",
            ),
        ];

        for (cmd, expected_canonical, expected_bus) in cases {
            match parse_command_str(cmd).unwrap() {
                S2Command::Watch(spec) => {
                    let ns = spec
                        .namespace
                        .as_ref()
                        .unwrap_or_else(|| panic!("expected namespace watch target for `{cmd}`"));
                    assert_eq!(ns.canonical, expected_canonical, "for `{cmd}`");
                    assert_eq!(ns.event_bus_namespace(), expected_bus, "for `{cmd}`");
                }
                other => panic!("expected Watch for `{cmd}`, got {other:?}"),
            }
        }

        // Full clause support (`where`, `select`, `every`, `within`, `take`, `changes_only`, `as`)
        let rich = match parse_command_str(
            "watch audio.devices.playback where connected select name,volume every 250ms within 5s take 3 changes_only as ndjson",
        )
        .unwrap()
        {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch, got {other:?}"),
        };
        assert_eq!(
            rich.namespace.as_ref().unwrap().canonical,
            "system.audio.devices.playback"
        );
        assert!(rich.wire_query.filter.is_some());
        assert_eq!(
            rich.wire_query.select.as_deref(),
            Some(&["name".to_owned(), "volume".to_owned()][..])
        );
        assert_eq!(rich.interval, Duration::from_millis(250));
        assert_eq!(rich.within, Some(Duration::from_secs(5)));
        assert_eq!(rich.take, Some(3));
        assert!(rich.no_initial);
        assert_eq!(
            rich.output_format,
            Some(S2OutputFormat::Wire(WireFormat::Ndjson))
        );

        // `watch clipboard changes_only` & `watch appearance` control clauses + suffix syntax
        let clip = match parse_command_str("watch clipboard changes_only take 2 every 100ms").unwrap() {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch, got {other:?}"),
        };
        assert_eq!(clip.namespace.as_ref().unwrap().canonical, "system.clipboard");
        assert!(clip.no_initial);
        assert_eq!(clip.take, Some(2));
        assert_eq!(clip.interval, Duration::from_millis(100));

        let app = match parse_command_str(
            "appearance watch changes_only every 2s within 10s take 1 as cbor-seq",
        )
        .unwrap()
        {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch, got {other:?}"),
        };
        assert_eq!(app.namespace.as_ref().unwrap().canonical, "system.appearance");
        assert!(app.no_initial);
        assert_eq!(app.interval, Duration::from_secs(2));
        assert_eq!(app.within, Some(Duration::from_secs(10)));
        assert_eq!(app.take, Some(1));
        assert_eq!(
            app.output_format,
            Some(S2OutputFormat::Wire(WireFormat::CborSeq))
        );

        // `parse_namespace_watch_query_str` helper for Web `/api/watch`
        let web_spec =
            parse_namespace_watch_query_str("display.monitors", "where primary select name take 1")
                .unwrap();
        assert_eq!(
            web_spec.namespace.as_ref().unwrap().canonical,
            "system.display.monitors"
        );
        assert!(web_spec.wire_query.filter.is_some());
        assert_eq!(web_spec.take, Some(1));

        let non_watchable = parse_namespace_watch_query_str("clock.utc", "");
        assert!(matches!(non_watchable, Err(S2Error::Query { .. })));
    }

    #[tokio::test]
    async fn stream_watch_tier0_namespaces_with_fixture_adapter() {
        use futures_util::StreamExt;

        let engine = Arc::new(S2Engine::new(Arc::new(FixtureAdapter)));

        // 1. `system.audio.devices` with `where`, `select` (excluding `id`!), and `take`
        let audio_spec = match parse_command_str(
            "watch audio.devices where connected select name,volume take 2 within 2s",
        )
        .unwrap()
        {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch, got {other:?}"),
        };
        let audio_events: Vec<_> = engine
            .watch(audio_spec)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(audio_events.len(), 2);
        for ev in &audio_events {
            assert_eq!(ev.domain, "system.audio.devices");
            assert_eq!(ev.event, StreamEventKind::snapshot);
            assert!(!ev.key.is_empty(), "key must be extracted from `id`");
            assert!(ev.row.get("name").is_some());
            assert!(ev.row.get("volume").is_some());
            assert!(
                ev.row.get("id").is_none(),
                "injected key column must be stripped from projected row"
            );
        }

        // 2. `system.display.monitors` with `where primary` and `take 1`
        let disp_spec = match parse_command_str(
            "watch display.monitors where primary select name,width,height take 1 within 2s",
        )
        .unwrap()
        {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch, got {other:?}"),
        };
        let disp_events: Vec<_> = engine
            .watch(disp_spec)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(disp_events.len(), 1);
        assert_eq!(disp_events[0].domain, "system.display.monitors");
        assert_eq!(disp_events[0].event, StreamEventKind::snapshot);
        assert!(!disp_events[0].key.is_empty());
        assert!(disp_events[0].row.get("width").is_some());

        // 3. `system.appearance` subtree emits single keyed row `"system.appearance"`
        let app_spec = match parse_command_str("watch appearance take 1 within 2s").unwrap() {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch, got {other:?}"),
        };
        let app_events: Vec<_> = engine
            .watch(app_spec)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(app_events.len(), 1);
        assert_eq!(app_events[0].domain, "system.appearance");
        assert_eq!(app_events[0].key, "system.appearance");
        assert_eq!(app_events[0].row["theme"], "dark");

        // 4. `system.clipboard` emits `ClipboardMimeEntry` rows keyed by `mime`
        let clip_spec = match parse_command_str(
            "watch clipboard where kind=image select kind,bytes take 1 within 2s",
        )
        .unwrap()
        {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch, got {other:?}"),
        };
        let clip_events: Vec<_> = engine
            .watch(clip_spec)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(clip_events.len(), 1);
        assert_eq!(clip_events[0].domain, "system.clipboard");
        assert_eq!(clip_events[0].key, "image/png");
        assert_eq!(clip_events[0].row["bytes"], 4096);
        assert!(clip_events[0].row.get("mime").is_none());
    }

    #[tokio::test]
    async fn stream_watch_namespace_os_pushed_deltas_via_wait_namespace_event() {
        use futures_util::StreamExt;
        use std::sync::Mutex;

        struct PushNamespaceAdapter {
            audio_polls: AtomicUsize,
            appearance_polls: AtomicUsize,
            waited_namespaces: Mutex<Vec<String>>,
        }

        impl PlatformAdapter for PushNamespaceAdapter {
            fn info(&self) -> AdapterInfo {
                FixtureAdapter.info()
            }
            fn host_facts(&self) -> Result<HostFacts, S2Error> {
                FixtureAdapter.host_facts()
            }
            fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
                FixtureAdapter.memory_pools()
            }
            fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
                FixtureAdapter.storage_volumes()
            }
            fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
                FixtureAdapter.devices()
            }
            fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
                FixtureAdapter.services(point_key)
            }
            fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
                FixtureAdapter.processes()
            }
            fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
                FixtureAdapter.sockets()
            }
            fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
                FixtureAdapter.metrics()
            }
            fn service_verb(
                &self,
                id: &str,
                verb: s2_spec::ServiceVerb,
                dry_run: bool,
            ) -> Result<MutationReceipt, S2Error> {
                FixtureAdapter.service_verb(id, verb, dry_run)
            }
            fn wait_namespace_event(&self, namespace: &str, _timeout: Duration) -> bool {
                self.waited_namespaces
                    .lock()
                    .unwrap()
                    .push(namespace.to_owned());
                true
            }
            fn namespace_audio_devices(&self) -> Result<Vec<s2_spec::AudioDeviceRecord>, S2Error> {
                let tick = self.audio_polls.fetch_add(1, Ordering::SeqCst);
                let mut devs = vec![s2_spec::AudioDeviceRecord {
                    id: "speakers-realtek".into(),
                    native_id: "spk-1".into(),
                    name: "Realtek Speakers".into(),
                    direction: AudioDirection::Playback,
                    is_default: true,
                    connected: true,
                    volume: if tick == 0 { 0.5 } else { 0.8 },
                    muted: false,
                    channels: 2,
                    layout: "stereo".into(),
                    sample_rate_hz: 48_000,
                }];
                if tick == 0 {
                    devs.push(s2_spec::AudioDeviceRecord {
                        id: "bt-headset".into(),
                        native_id: "bt-1".into(),
                        name: "Bluetooth Headset".into(),
                        direction: AudioDirection::Playback,
                        is_default: false,
                        connected: true,
                        volume: 0.7,
                        muted: false,
                        channels: 2,
                        layout: "stereo".into(),
                        sample_rate_hz: 48_000,
                    });
                } else {
                    devs.push(s2_spec::AudioDeviceRecord {
                        id: "usb-dac".into(),
                        native_id: "usb-1".into(),
                        name: "USB DAC".into(),
                        direction: AudioDirection::Playback,
                        is_default: false,
                        connected: true,
                        volume: 0.6,
                        muted: false,
                        channels: 2,
                        layout: "stereo".into(),
                        sample_rate_hz: 96_000,
                    });
                }
                Ok(devs)
            }
            fn namespace_get(
                &self,
                path: &NamespacePath,
                mime_hint: Option<&str>,
            ) -> Result<NamespaceReadReport, S2Error> {
                if path.canonical == "system.appearance" {
                    let tick = self.appearance_polls.fetch_add(1, Ordering::SeqCst);
                    let mut entries = std::collections::BTreeMap::new();
                    entries.insert(
                        "theme".into(),
                        serde_json::json!(if tick == 0 { "dark" } else { "light" }),
                    );
                    entries.insert("background.color".into(), serde_json::json!("#1e1e2e"));
                    return Ok(NamespaceReadReport {
                        namespace: "system.appearance".into(),
                        kind: NamespaceKind::Subtree,
                        access: NamespaceAccess::Ro,
                        sensitivity: NamespaceSensitivity::Control,
                        backend: "mock/dwm".into(),
                        value: NamespaceValue::Subtree { entries },
                    });
                }
                FixtureAdapter.namespace_get(path, mime_hint)
            }
        }

        let mock = Arc::new(PushNamespaceAdapter {
            audio_polls: AtomicUsize::new(0),
            appearance_polls: AtomicUsize::new(0),
            waited_namespaces: Mutex::new(Vec::new()),
        });
        let engine = Arc::new(S2Engine::new(Arc::clone(&mock) as Arc<dyn PlatformAdapter>));

        // Audio devices `changes_only` detects `changed` (volume), `added` (usb-dac), `removed` (bt-headset)
        let audio_spec = match parse_command_str(
            "watch audio.devices.playback changes_only take 3 every 5s within 2s",
        )
        .unwrap()
        {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch, got {other:?}"),
        };
        let audio_events: Vec<_> = engine
            .watch(audio_spec)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(audio_events.len(), 3);
        let changed = audio_events
            .iter()
            .find(|e| e.event == StreamEventKind::changed)
            .expect("expected changed event");
        assert_eq!(changed.key, "speakers-realtek");
        assert_eq!(changed.changed_fields, vec!["volume".to_owned()]);
        assert!(
            audio_events
                .iter()
                .any(|e| e.event == StreamEventKind::added && e.key == "usb-dac")
        );
        assert!(
            audio_events
                .iter()
                .any(|e| e.event == StreamEventKind::removed && e.key == "bt-headset")
        );

        // Appearance `changes_only` detects theme dark -> light
        let app_spec =
            match parse_command_str("watch appearance changes_only take 1 every 5s within 2s")
                .unwrap()
            {
                S2Command::Watch(spec) => spec,
                other => panic!("expected Watch, got {other:?}"),
            };
        let app_events: Vec<_> = engine
            .watch(app_spec)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(app_events.len(), 1);
        assert_eq!(app_events[0].event, StreamEventKind::changed);
        assert_eq!(app_events[0].key, "system.appearance");
        assert_eq!(app_events[0].changed_fields, vec!["theme".to_owned()]);
        assert_eq!(app_events[0].row["theme"], "light");

        let waited = mock.waited_namespaces.lock().unwrap().clone();
        assert!(waited.contains(&"system.audio.devices".to_owned()));
        assert!(waited.contains(&"system.appearance".to_owned()));
    }

    #[tokio::test]
    async fn audio_tap_hub_self_heals_on_device_invalidation_and_exits_on_fatal_error() {
        use std::sync::atomic::AtomicBool;

        struct SelfHealingAudioAdapter {
            attempts: Arc<AtomicUsize>,
            fatal_on_reattach: bool,
        }

        impl PlatformAdapter for SelfHealingAudioAdapter {
            fn info(&self) -> AdapterInfo {
                FixtureAdapter.info()
            }
            fn host_facts(&self) -> Result<HostFacts, S2Error> {
                FixtureAdapter.host_facts()
            }
            fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
                FixtureAdapter.memory_pools()
            }
            fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
                FixtureAdapter.storage_volumes()
            }
            fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
                FixtureAdapter.devices()
            }
            fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
                FixtureAdapter.services(point_key)
            }
            fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
                FixtureAdapter.processes()
            }
            fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
                FixtureAdapter.sockets()
            }
            fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
                FixtureAdapter.metrics()
            }
            fn service_verb(
                &self,
                id: &str,
                verb: s2_spec::ServiceVerb,
                dry_run: bool,
            ) -> Result<MutationReceipt, S2Error> {
                FixtureAdapter.service_verb(id, verb, dry_run)
            }
            fn start_audio_capture(
                &self,
                _device_key: Option<&str>,
                _direction: AudioDirection,
                tx: tokio::sync::broadcast::Sender<Arc<RawAudioChunk>>,
                stop: Arc<AtomicBool>,
            ) -> Result<(AudioCaptureInfo, std::thread::JoinHandle<()>), S2Error> {
                let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
                if attempt == 0 {
                    let info = AudioCaptureInfo {
                        device_id: "bt-headset".into(),
                        sample_rate_hz: 48_000,
                        native_channels: 2,
                    };
                    let handle = std::thread::spawn(move || {
                        // Emit 4 chunks then exit prematurely (simulating AUDCLNT_E_DEVICE_INVALIDATED)
                        for _ in 0..4 {
                            if stop.load(Ordering::Relaxed) {
                                return;
                            }
                            let _ = tx.send(Arc::new(RawAudioChunk {
                                device_id: "bt-headset".into(),
                                sample_rate_hz: 48_000,
                                native_channels: 2,
                                samples: vec![0.25; FFT_SIZE * 2],
                            }));
                            std::thread::sleep(Duration::from_millis(25));
                        }
                    });
                    return Ok((info, handle));
                }

                if self.fatal_on_reattach {
                    return Err(S2Error::CapabilityUnavailable {
                        namespace: "system.audio.spectrum".into(),
                        host: "node-zero".into(),
                        reason: "audio subsystem permanently disabled".into(),
                        siblings: Vec::new(),
                    });
                }

                if attempt == 1 {
                    return Err(S2Error::Adapter(
                        "AUDCLNT_E_DEVICE_INVALIDATED: audio device invalidated".into(),
                    ));
                }

                let info = AudioCaptureInfo {
                    device_id: "usb-dac-fallback".into(),
                    sample_rate_hz: 44_100,
                    native_channels: 2,
                };
                let handle = std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let _ = tx.send(Arc::new(RawAudioChunk {
                            device_id: "usb-dac-fallback".into(),
                            sample_rate_hz: 44_100,
                            native_channels: 2,
                            samples: vec![0.35; FFT_SIZE * 2],
                        }));
                        std::thread::sleep(Duration::from_millis(15));
                    }
                });
                Ok((info, handle))
            }
        }

        // 1. Recoverable invalidation -> re-attach succeeds on attempt #2 with new device_id
        let attempts = Arc::new(AtomicUsize::new(0));
        let adapter: Arc<dyn PlatformAdapter> = Arc::new(SelfHealingAudioAdapter {
            attempts: Arc::clone(&attempts),
            fatal_on_reattach: false,
        });
        let hub = AudioTapHub::new();
        let mut sub = hub
            .subscribe_analyzed(&adapter, None, AudioDirection::Playback)
            .unwrap();
        assert_eq!(sub.info.device_id, "bt-headset");

        let mut seen_bt = false;
        let mut seen_fallback = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while tokio::time::Instant::now() < deadline && !(seen_bt && seen_fallback) {
            match tokio::time::timeout_at(deadline, sub.rx.recv()).await {
                Ok(Ok(frame)) => {
                    if frame.device_id == "bt-headset" {
                        seen_bt = true;
                    } else if frame.device_id == "usb-dac-fallback" {
                        assert_eq!(frame.sample_rate_hz, 44_100);
                        seen_fallback = true;
                    }
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                    panic!("audio stream terminated prematurely instead of self-healing");
                }
                Err(_) => break,
            }
        }
        assert!(seen_bt, "expected frames from initial device `bt-headset`");
        assert!(
            seen_fallback,
            "expected continuous frames after self-healing re-attach to `usb-dac-fallback`"
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        drop(sub);
        assert_eq!(hub.active_tap_count(), 0);

        // 2. Fatal CapabilityUnavailable on re-attach stops retrying immediately and closes rx
        let fatal_attempts = Arc::new(AtomicUsize::new(0));
        let fatal_adapter: Arc<dyn PlatformAdapter> = Arc::new(SelfHealingAudioAdapter {
            attempts: Arc::clone(&fatal_attempts),
            fatal_on_reattach: true,
        });
        let fatal_hub = AudioTapHub::new();
        let mut fatal_sub = fatal_hub
            .subscribe_analyzed(&fatal_adapter, None, AudioDirection::Playback)
            .unwrap();
        let mut closed = false;
        let fatal_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < fatal_deadline {
            match tokio::time::timeout_at(fatal_deadline, fatal_sub.rx.recv()).await {
                Ok(Ok(_)) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                    closed = true;
                    break;
                }
                Err(_) => break,
            }
        }
        assert!(closed, "fatal re-attach error must close subscriber stream cleanly");
        assert_eq!(
            fatal_attempts.load(Ordering::SeqCst),
            2,
            "fatal CapabilityUnavailable must stop retrying after first re-attach failure"
        );
    }

    #[test]
    fn system_events_parse_watch_and_proto_schema() {
        let cmd1 = parse_command_str(
            "watch system.events where category=audio.device and (event=connect or event=disconnect)",
        )
        .expect("parse watch system.events");
        match cmd1 {
            S2Command::Watch(spec) => {
                let ns = spec.namespace.expect("namespace target");
                assert_eq!(ns.canonical, "system.events");
                assert_eq!(ns.codec_entity(), Some("system.events"));
                assert_eq!(ns.policy_namespace(), "system.events");
                assert_eq!(spec.interval, std::time::Duration::from_secs(1));
                assert!(spec.wire_query.filter.is_some());
            }
            other => panic!("expected Watch command, got {other:?}"),
        }

        let cmd2 = parse_command_str(
            "watch events where category in (audio.device, display.monitor) as cbor-seq",
        )
        .expect("parse watch events with in-list and cbor-seq");
        match cmd2 {
            S2Command::Watch(spec) => {
                let ns = spec.namespace.expect("namespace target");
                assert_eq!(ns.canonical, "system.events");
                assert_eq!(ns.codec_entity(), Some("system.events"));
                assert_eq!(
                    spec.output_format,
                    Some(S2OutputFormat::Wire(WireFormat::CborSeq))
                );
                assert!(spec.wire_query.filter.is_some());
            }
            other => panic!("expected Watch command, got {other:?}"),
        }

        let spec3 = parse_namespace_watch_query_str(
            "event",
            "where category=audio.device select ts_ms,category,event,target,detail take 2 within 5s",
        )
        .expect("parse_namespace_watch_query_str for event moniker");
        assert_eq!(
            spec3.namespace.as_ref().map(|n| n.canonical.as_str()),
            Some("system.events")
        );
        assert_eq!(spec3.take, Some(2));
        assert_eq!(spec3.within, Some(std::time::Duration::from_secs(5)));
        assert_eq!(
            spec3.wire_query.select,
            Some(vec![
                "ts_ms".into(),
                "category".into(),
                "event".into(),
                "target".into(),
                "detail".into(),
            ])
        );

        let engine = S2Engine::new(Arc::new(FixtureAdapter));
        let proto = engine.proto_schema("events").expect("proto schema for events");
        assert!(proto.contains("syntax = \"proto3\";"));
        assert!(proto.contains("message SystemEventRecord"));
        assert!(proto.contains("SystemEventRecordBatch"));
        assert!(proto.contains("string category"));
        assert!(proto.contains("string event"));
        assert!(proto.contains("string target"));
        assert!(proto.contains("string detail"));
        assert!(proto.contains("string source"));
    }

    #[tokio::test]
    async fn system_events_stream_filters_os_push_events_with_low_latency_and_take() {
        use futures_util::StreamExt;
        use s2_spec::{StreamEventKind, SystemEventRecord};
        use std::time::{Duration, Instant};

        struct MockOsEventsAdapter {
            tx: tokio::sync::broadcast::Sender<SystemEventRecord>,
        }

        impl PlatformAdapter for MockOsEventsAdapter {
            fn info(&self) -> AdapterInfo {
                FixtureAdapter.info()
            }
            fn host_facts(&self) -> Result<HostFacts, S2Error> {
                FixtureAdapter.host_facts()
            }
            fn memory_pools(&self) -> Result<Vec<s2_spec::MemoryPool>, S2Error> {
                FixtureAdapter.memory_pools()
            }
            fn storage_volumes(&self) -> Result<Vec<s2_spec::StorageVolume>, S2Error> {
                FixtureAdapter.storage_volumes()
            }
            fn devices(
                &self,
            ) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
                FixtureAdapter.devices()
            }
            fn services(&self, point_key: Option<&str>) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
                FixtureAdapter.services(point_key)
            }
            fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
                FixtureAdapter.processes()
            }
            fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
                FixtureAdapter.sockets()
            }
            fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
                FixtureAdapter.metrics()
            }
            fn service_verb(
                &self,
                id: &str,
                verb: s2_spec::ServiceVerb,
                dry_run: bool,
            ) -> Result<MutationReceipt, S2Error> {
                FixtureAdapter.service_verb(id, verb, dry_run)
            }
            fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
                FixtureAdapter.namespace_capabilities()
            }
            fn subscribe_system_events(
                &self,
            ) -> Option<tokio::sync::broadcast::Receiver<SystemEventRecord>> {
                Some(self.tx.subscribe())
            }
        }

        let (tx, _) = tokio::sync::broadcast::channel(32);
        let adapter = Arc::new(MockOsEventsAdapter { tx: tx.clone() });
        let engine = Arc::new(S2Engine::new(adapter));

        let spec = match parse_command_str(
            "watch system.events where category=audio.device and (event=connect or event=disconnect) select ts_ms,category,event,target,detail take 2 within 2s",
        )
        .unwrap()
        {
            S2Command::Watch(s) => s,
            other => panic!("expected Watch, got {other:?}"),
        };

        let mut stream = stream_watch(Arc::clone(&engine), spec);

        // Push connect, volume (must be filtered out), and disconnect events over OS broadcast channel.
        let started = Instant::now();
        let tx_bg = tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let _ = tx_bg.send(SystemEventRecord {
                id: "aud-1".into(),
                ts_ms: 1_700_000_000_001,
                category: "audio.device".into(),
                event: "connect".into(),
                target: "bt-headset".into(),
                detail: "Sony WH-1000XM5 connected".into(),
                source: "win32/mmdevice".into(),
            });
            let _ = tx_bg.send(SystemEventRecord {
                id: "aud-2".into(),
                ts_ms: 1_700_000_000_002,
                category: "audio.device".into(),
                event: "volume".into(),
                target: "bt-headset".into(),
                detail: "volume=0.80".into(),
                source: "win32/mmdevice".into(),
            });
            let _ = tx_bg.send(SystemEventRecord {
                id: "aud-3".into(),
                ts_ms: 1_700_000_000_003,
                category: "audio.device".into(),
                event: "disconnect".into(),
                target: "bt-headset".into(),
                detail: "Sony WH-1000XM5 disconnected".into(),
                source: "win32/mmdevice".into(),
            });
        });

        let mut collected = Vec::new();
        while let Some(item) = stream.next().await {
            collected.push(item.expect("stream event ok"));
        }
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_millis(50),
            "expected real-time OS-push delivery < 50ms, took {elapsed:?}"
        );
        assert_eq!(collected.len(), 2, "expected exact take=2 events");

        assert_eq!(collected[0].domain, "system.events");
        assert_eq!(collected[0].event, StreamEventKind::added);
        assert_eq!(collected[0].key, "aud-1");
        assert_eq!(collected[0].row["category"], "audio.device");
        assert_eq!(collected[0].row["event"], "connect");
        assert_eq!(collected[0].row["target"], "bt-headset");
        assert!(collected[0].row.get("source").is_none(), "select should omit unselected fields");

        assert_eq!(collected[1].domain, "system.events");
        assert_eq!(collected[1].event, StreamEventKind::added);
        assert_eq!(collected[1].key, "aud-3");
        assert_eq!(collected[1].row["category"], "audio.device");
        assert_eq!(collected[1].row["event"], "disconnect");
        assert_eq!(collected[1].row["target"], "bt-headset");

        // Verify unfiltered `watch events take 1` emits only the single lightweight `ready` event
        // (no initial snapshot flood of fixture services/devices/sockets).
        let ready_spec = match parse_command_str("watch events take 1 within 1s").unwrap() {
            S2Command::Watch(s) => s,
            other => panic!("expected Watch, got {other:?}"),
        };
        let mut ready_stream = stream_watch(Arc::clone(&engine), ready_spec);
        let ready_ev = ready_stream
            .next()
            .await
            .expect("ready event")
            .expect("ready event ok");
        assert_eq!(ready_ev.event, StreamEventKind::snapshot);
        assert_eq!(ready_ev.row["category"], "system");
        assert_eq!(ready_ev.row["event"], "ready");
        assert_eq!(ready_ev.row["target"], "system.events");
        assert!(ready_stream.next().await.is_none());
    }

    #[tokio::test]
    async fn system_events_reconciles_live_diffs_without_initial_flood_and_recovers_lag() {
        use futures_util::StreamExt;
        use s2_spec::{AudioDeviceRecord, ServiceStatus, StreamEventKind, SystemEventRecord};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        struct MutatingReconcileAdapter {
            flipped: Arc<AtomicBool>,
        }

        impl PlatformAdapter for MutatingReconcileAdapter {
            fn info(&self) -> AdapterInfo {
                FixtureAdapter.info()
            }
            fn host_facts(&self) -> Result<HostFacts, S2Error> {
                FixtureAdapter.host_facts()
            }
            fn memory_pools(&self) -> Result<Vec<s2_spec::MemoryPool>, S2Error> {
                FixtureAdapter.memory_pools()
            }
            fn storage_volumes(&self) -> Result<Vec<s2_spec::StorageVolume>, S2Error> {
                FixtureAdapter.storage_volumes()
            }
            fn devices(
                &self,
            ) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
                FixtureAdapter.devices()
            }
            fn services(&self, point_key: Option<&str>) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
                let mut svcs = FixtureAdapter.services(point_key)?;
                if self.flipped.load(Ordering::SeqCst)
                    && let Some(spooler) = svcs.iter_mut().find(|s| s.id == "Spooler")
                {
                    spooler.status = ServiceStatus::up;
                    spooler.pid = Some(9999);
                }
                Ok(svcs)
            }
            fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
                FixtureAdapter.processes()
            }
            fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
                FixtureAdapter.sockets()
            }
            fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
                FixtureAdapter.metrics()
            }
            fn service_verb(
                &self,
                id: &str,
                verb: s2_spec::ServiceVerb,
                dry_run: bool,
            ) -> Result<MutationReceipt, S2Error> {
                FixtureAdapter.service_verb(id, verb, dry_run)
            }
            fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
                FixtureAdapter.namespace_capabilities()
            }
            fn namespace_display_monitors(
                &self,
            ) -> Result<Vec<s2_spec::DisplayMonitorRecord>, S2Error> {
                FixtureAdapter.namespace_display_monitors()
            }
            fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
                let mut devs = FixtureAdapter.namespace_audio_devices()?;
                if self.flipped.load(Ordering::SeqCst)
                    && let Some(cam) = devs.iter_mut().find(|d| d.id == "webcam-mic")
                {
                    cam.connected = true;
                }
                Ok(devs)
            }
        }

        let flipped = Arc::new(AtomicBool::new(false));
        let engine = Arc::new(S2Engine::new(Arc::new(MutatingReconcileAdapter {
            flipped: Arc::clone(&flipped),
        })));

        let spec = match parse_command_str(
            "watch events where category in (service, audio.device) every 250ms take 2 within 2s",
        )
        .unwrap()
        {
            S2Command::Watch(s) => s,
            other => panic!("expected Watch, got {other:?}"),
        };

        let mut stream = stream_watch(Arc::clone(&engine), spec);
        let flip_bg = Arc::clone(&flipped);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            flip_bg.store(true, Ordering::SeqCst);
        });

        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item.expect("reconciled event ok"));
        }

        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|e| e.event == StreamEventKind::added));
        assert!(
            events.iter().any(|e| {
                e.row["category"] == "service"
                    && e.row["event"] == "started"
                    && e.row["target"] == "Spooler"
            }),
            "expected Spooler service started transition, got {events:?}"
        );
        assert!(
            events.iter().any(|e| {
                e.row["category"] == "audio.device"
                    && e.row["event"] == "connect"
                    && e.row["target"] == "webcam-mic"
            }),
            "expected fallback audio.device connect transition, got {events:?}"
        );

        // Verify broadcast RecvError::Lagged(_) is gracefully skipped instead of failing the stream.
        struct LaggingEventsAdapter {
            tx: tokio::sync::broadcast::Sender<SystemEventRecord>,
        }
        impl PlatformAdapter for LaggingEventsAdapter {
            fn info(&self) -> AdapterInfo { FixtureAdapter.info() }
            fn host_facts(&self) -> Result<HostFacts, S2Error> { FixtureAdapter.host_facts() }
            fn memory_pools(&self) -> Result<Vec<s2_spec::MemoryPool>, S2Error> { FixtureAdapter.memory_pools() }
            fn storage_volumes(&self) -> Result<Vec<s2_spec::StorageVolume>, S2Error> { FixtureAdapter.storage_volumes() }
            fn devices(&self) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> { FixtureAdapter.devices() }
            fn services(&self, k: Option<&str>) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> { FixtureAdapter.services(k) }
            fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> { FixtureAdapter.processes() }
            fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> { FixtureAdapter.sockets() }
            fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> { FixtureAdapter.metrics() }
            fn service_verb(&self, id: &str, v: s2_spec::ServiceVerb, d: bool) -> Result<MutationReceipt, S2Error> {
                FixtureAdapter.service_verb(id, v, d)
            }
            fn subscribe_system_events(&self) -> Option<tokio::sync::broadcast::Receiver<SystemEventRecord>> {
                Some(self.tx.subscribe())
            }
        }

        let (lag_tx, _) = tokio::sync::broadcast::channel(2);
        let lag_engine = Arc::new(S2Engine::new(Arc::new(LaggingEventsAdapter {
            tx: lag_tx.clone(),
        })));
        let lag_spec = match parse_command_str(
            "watch events where category=appearance changes_only take 1 within 1s",
        )
        .unwrap()
        {
            S2Command::Watch(s) => s,
            other => panic!("expected Watch, got {other:?}"),
        };
        let mut lag_stream = stream_watch(lag_engine, lag_spec);
        // Overflow channel capacity (2) before first poll to trigger RecvError::Lagged.
        for i in 0..5u64 {
            let _ = lag_tx.send(SystemEventRecord {
                id: format!("app-{i}"),
                ts_ms: 1_700_000_000_100 + i,
                category: "appearance".into(),
                event: "theme_changed".into(),
                target: "system.appearance.theme".into(),
                detail: format!("dark-{i}"),
                source: "win32/registry".into(),
            });
        }
        let recovered = lag_stream
            .next()
            .await
            .expect("should recover after Lagged")
            .expect("recovered event ok");
        assert_eq!(recovered.row["category"], "appearance");
        assert_eq!(recovered.row["event"], "theme_changed");
    }

    #[test]
    fn s2_04_capability_reconciliation_unifies_describe_capabilities_setup_and_card() {
        use s2_spec::{
            CapabilityAvailability, CapabilityStatus, ElevationLevel, SetupCheckItem,
            SetupItemStatus, display_namespace_descriptors, wave1_namespace_descriptors,
        };

        struct ReconcileFixtureAdapter {
            setup_calls: AtomicUsize,
        }

        impl PlatformAdapter for ReconcileFixtureAdapter {
            fn info(&self) -> AdapterInfo {
                FixtureAdapter.info()
            }
            fn host_facts(&self) -> Result<HostFacts, S2Error> {
                FixtureAdapter.host_facts()
            }
            fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
                FixtureAdapter.memory_pools()
            }
            fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
                FixtureAdapter.storage_volumes()
            }
            fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
                FixtureAdapter.devices()
            }
            fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
                FixtureAdapter.services(point_key)
            }
            fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
                FixtureAdapter.processes()
            }
            fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
                FixtureAdapter.sockets()
            }
            fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
                FixtureAdapter.metrics()
            }
            fn service_verb(
                &self,
                id: &str,
                verb: ServiceVerb,
                dry_run: bool,
            ) -> Result<MutationReceipt, S2Error> {
                FixtureAdapter.service_verb(id, verb, dry_run)
            }
            fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
                let mut caps = wave1_namespace_descriptors(
                    "linux/audio-none",
                    "linux/unsupported-appearance",
                    "linux/timedatectl",
                    "linux/wl-clipboard",
                );
                caps.extend(display_namespace_descriptors("linux/headless"));
                caps.push(NamespaceDescriptor {
                    namespace: "system.power.reboot".into(),
                    monikers: "power".into(),
                    kind: NamespaceKind::Action,
                    access: NamespaceAccess::Exec,
                    sensitivity: NamespaceSensitivity::Privileged,
                    exposure: String::new(),
                    availability: CapabilityAvailability::available(),
                    value_type: "action".into(),
                    backend: "linux/logind".into(),
                    summary: "Reboot host".into(),
                    elevation_required: true,
                    example: "s2 run power.reboot --dry-run".into(),
                    params: Vec::new(),
                    item_properties: Vec::new(),
                });
                caps
            }
            fn setup_check(&self) -> Result<SetupReport, S2Error> {
                self.setup_calls.fetch_add(1, Ordering::AcqRel);
                let info = self.info();
                let facts = self.host_facts()?;
                Ok(SetupReport::from_items(
                    facts.hostname,
                    facts.os_family,
                    facts.os_version,
                    "systemd".into(),
                    info.adapter_id,
                    info.caller_user,
                    info.elevation == ElevationLevel::elevated,
                    vec![
                        SetupCheckItem {
                            id: "media.ffmpeg".into(),
                            category: SetupCategory::media_desktop,
                            title: "Install ffmpeg for display/media capture".into(),
                            status: SetupItemStatus::optional,
                            requires_elevation: false,
                            elevation_tool: String::new(),
                            impact_without: "Basic capture only".into(),
                            unlocks: "Display H.264 stream encoding".into(),
                            detected_detail: "ffmpeg missing".into(),
                            native_commands: Vec::new(),
                            config_snippet: None,
                            auto_applicable: false,
                        },
                        SetupCheckItem {
                            id: "priv.sudo".into(),
                            category: SetupCategory::privileges,
                            title: "Configure sudo elevation".into(),
                            status: SetupItemStatus::action_needed,
                            requires_elevation: true,
                            elevation_tool: "sudo".into(),
                            impact_without: "Read-only telemetry works".into(),
                            unlocks: "Privileged host actions".into(),
                            detected_detail: "standard user".into(),
                            native_commands: vec!["visudo".into()],
                            config_snippet: None,
                            auto_applicable: false,
                        },
                        SetupCheckItem {
                            id: "clipboard.wl".into(),
                            category: SetupCategory::media_desktop,
                            title: "Clipboard helper".into(),
                            status: SetupItemStatus::satisfied,
                            requires_elevation: false,
                            elevation_tool: String::new(),
                            impact_without: String::new(),
                            unlocks: "Clipboard access".into(),
                            detected_detail: "wl-clipboard installed".into(),
                            native_commands: Vec::new(),
                            config_snippet: None,
                            auto_applicable: false,
                        },
                    ],
                ))
            }
        }

        let adapter = Arc::new(ReconcileFixtureAdapter {
            setup_calls: AtomicUsize::new(0),
        });
        let engine = S2Engine::new(Arc::clone(&adapter) as Arc<dyn PlatformAdapter>);

        // 1. Reconciled capabilities list (`s2 capabilities`)
        let caps_resp = engine.execute_str("capabilities").unwrap();
        let rows = match caps_resp {
            S2Response::QueryResult { rows, .. } => rows,
            other => panic!("expected QueryResult, got {other:?}"),
        };
        let row_by_ns = |ns: &str| -> &Value {
            rows.iter()
                .find(|r| r["namespace"] == ns)
                .unwrap_or_else(|| panic!("missing capability row `{ns}`"))
        };

        // Display on headless backend -> SessionUnavailable + linked `media.ffmpeg`
        let disp_row = row_by_ns("system.display.capture");
        assert_eq!(disp_row["status"], "session_unavailable");
        assert_eq!(disp_row["session_available"], false);
        assert_eq!(disp_row["setup_item_id"], "media.ffmpeg");
        assert!(disp_row["unavailable_reason"].is_string());

        // Describe agrees identically with capabilities row
        let disp_desc = engine
            .describe_namespace(&NamespacePath::parse("display.capture").unwrap())
            .unwrap();
        assert_eq!(disp_desc.availability.status, CapabilityStatus::SessionUnavailable);
        assert!(!disp_desc.availability.session_available);
        assert_eq!(
            disp_desc.availability.setup_item_id.as_deref(),
            Some("media.ffmpeg")
        );
        assert_eq!(disp_desc.backend, disp_row["backend"].as_str().unwrap());

        // Audio with `none` backend -> HardwareAbsent
        let audio_desc = engine
            .describe_namespace(&NamespacePath::parse("audio.volume").unwrap())
            .unwrap();
        let audio_row = row_by_ns("system.audio.volume");
        assert_eq!(audio_desc.availability.status, CapabilityStatus::HardwareAbsent);
        assert!(!audio_desc.availability.hardware_present);
        assert_eq!(audio_row["status"], "hardware_absent");

        // Appearance with `unsupported` backend -> Unsupported
        let app_desc = engine
            .describe_namespace(&NamespacePath::parse("appearance.theme").unwrap())
            .unwrap();
        let app_row = row_by_ns("system.appearance.theme");
        assert_eq!(app_desc.availability.status, CapabilityStatus::Unsupported);
        assert!(!app_desc.availability.implemented);
        assert_eq!(app_row["status"], "unsupported");

        // Explicitly lock `system.power.reboot` to `run=off` to test PermissionDenied + setup link reconciliation
        let mut restricted_policy = engine.policy();
        restricted_policy.overrides.insert(
            "system.power.reboot".into(),
            s2_spec::NamespaceRule {
                run: Some(TrustRing::Off),
                ..Default::default()
            },
        );
        engine.set_policy(restricted_policy);
        let cap_rows: Vec<serde_json::Value> = match engine.execute_str("capabilities").unwrap() {
            S2Response::QueryResult { rows, .. } => rows,
            other => panic!("expected capabilities QueryResult, got {other:?}"),
        };
        let row_by_ns = |ns: &str| -> serde_json::Value {
            cap_rows
                .iter()
                .find(|r| r["namespace"].as_str() == Some(ns))
                .cloned()
                .unwrap_or_else(|| panic!("missing capability row `{ns}`"))
        };

        // Power reboot (`run=off` policy + elevation_required) -> PermissionDenied + linked `priv.sudo`
        let reboot_desc = engine
            .describe_namespace(&NamespacePath::parse("power.reboot").unwrap())
            .unwrap();
        let reboot_row = row_by_ns("system.power.reboot");
        assert_eq!(reboot_desc.availability.status, CapabilityStatus::PermissionDenied);
        assert!(!reboot_desc.availability.caller_permitted);
        assert_eq!(reboot_desc.availability.setup_item_id.as_deref(), Some("priv.sudo"));
        assert_eq!(reboot_row["status"], "permission_denied");
        assert_eq!(reboot_row["caller_permitted"], false);
        assert_eq!(reboot_row["setup_item_id"], "priv.sudo");

        // Clipboard has satisfied setup item -> Available and setup_item_id MUST NOT be set!
        let clip_desc = engine
            .describe_namespace(&NamespacePath::parse("clipboard").unwrap())
            .unwrap();
        let clip_row = row_by_ns("system.clipboard");
        assert_eq!(clip_desc.availability.status, CapabilityStatus::Available);
        assert_eq!(clip_desc.availability.setup_item_id, None);
        assert_eq!(clip_row["status"], "available");
        assert!(clip_row.get("setup_item_id").is_none() || clip_row["setup_item_id"].is_null());

        // Remote Mesh caller evaluating clipboard sees PermissionDenied!
        let remote_clip = engine
            .describe_namespace_for_caller(
                &NamespacePath::parse("clipboard").unwrap(),
                TrustRing::Mesh,
                false,
            )
            .unwrap();
        assert_eq!(remote_clip.availability.status, CapabilityStatus::PermissionDenied);
        assert!(!remote_clip.availability.caller_permitted);

        // MachineCard MUST NOT advertise unavailable subsystems (`system.display`, `system.audio`,
        // `system.appearance`, `system.power`), while advertising available ones (`system.clock`, `system.clipboard`)!
        let card = match engine.execute_str("card").unwrap() {
            S2Response::Card(c) => c,
            other => panic!("expected Card, got {other:?}"),
        };
        let advertised: Vec<&str> = card.caps.split(',').collect();
        assert!(advertised.contains(&"system.clock"), "caps={}", card.caps);
        assert!(advertised.contains(&"system.clipboard"), "caps={}", card.caps);
        assert!(!advertised.contains(&"system.display"), "caps={}", card.caps);
        assert!(!advertised.contains(&"system.audio"), "caps={}", card.caps);
        assert!(!advertised.contains(&"system.appearance"), "caps={}", card.caps);
        assert!(!advertised.contains(&"system.power"), "caps={}", card.caps);

        // Setup was strictly read-only inspection (probed, never auto-applied).
        assert!(adapter.setup_calls.load(Ordering::Acquire) >= 1);
    }

    #[test]
    fn s2_04_mixed_boolean_vram_pruning_and_coverage_safety() {
        use s2_spec::{CardHealth, CardTrust, CoverageState, RawMemoryPoolAtom};

        fn mk_card(id: &str, vram_mb: u64, gpu: &str, coverage: CoverageState) -> MachineCard {
            MachineCard {
                id: id.into(),
                address: "192.168.1.10".into(),
                port: 7722,
                os: "linux".into(),
                distro: "Debian 13".into(),
                arch: "x86_64".into(),
                init: "systemd".into(),
                mode: CardMode::Ro,
                cpu_brand: "Test CPU".into(),
                cpu_cores: 8,
                cpu_threads: 16,
                dram_mb: 16_384,
                gpu: gpu.into(),
                vram_mb,
                storage_gb: 512,
                storage_buses: "nvme".into(),
                caps: "procfs,systemd".into(),
                health: CardHealth::Ok,
                anomalies: 0,
                coverage,
                trust: CardTrust::Ambient,
                https_url: String::new(),
            }
        }

        struct PruningTestFleet {
            cards: Vec<MachineCard>,
        }

        impl FleetProvider for PruningTestFleet {
            fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
                Ok(self.cards.clone())
            }
            fn remote_exec(&self, _peer: &MachineCard, _cmd: &str) -> Result<S2Response, S2Error> {
                unreachable!("should dispatch structured VersionedWireQuery")
            }
            fn supports_wire_query(&self) -> bool {
                true
            }
            fn remote_wire_query(
                &self,
                peer: &MachineCard,
                req: &VersionedWireQuery,
            ) -> Result<S2Response, (FleetFailureKind, String)> {
                let mut pools = vec![MemoryPool::from_atom(RawMemoryPoolAtom {
                    id: format!("dram-{}", peer.id),
                    name: "DRAM".into(),
                    medium: s2_spec::MemoryMedium::dram,
                    adapter: "system".into(),
                    total_mb: peer.dram_mb,
                    used_mb: 4096,
                    available_mb: peer.dram_mb.saturating_sub(4096),
                })];
                if peer.vram_mb > 0 {
                    pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
                        id: format!("vram-{}", peer.id),
                        name: "VRAM".into(),
                        medium: s2_spec::MemoryMedium::vram,
                        adapter: peer.gpu.clone(),
                        total_mb: peer.vram_mb,
                        used_mb: 1024,
                        available_mb: peer.vram_mb.saturating_sub(1024),
                    }));
                }
                finish_wire_query(
                    CanonicalDomain::Memory,
                    Archetype::pool_and_claims,
                    &pools,
                    req.wire_query.clone(),
                    req.details,
                )
                .map_err(|e| (classify_s2_error_for_fleet(&e), e.to_string()))
            }
        }

        let fleet = Arc::new(PruningTestFleet {
            cards: vec![
                mk_card("gpu-confirmed", 24_576, "RTX 4090", CoverageState::Available),
                mk_card("cpu-only-confirmed", 0, "none", CoverageState::Available),
                mk_card("unmeasured-gpu", 0, "AMD Radeon RX 7900 XTX", CoverageState::Available),
                mk_card("partial-coverage", 0, "none", CoverageState::Partial),
                mk_card("stale-coverage", 0, "none", CoverageState::Stale),
            ],
        });
        let engine = S2Engine::with_fleet(Arc::new(FixtureAdapter), fleet);

        // Queries that MUST NOT prune ANY peer (even cpu-only-confirmed!)
        for non_pruning_cmd in [
            "lan/all memory where medium=vram or medium=dram",
            "lan/all memory where not medium=vram",
            "lan/all memory where not (medium=vram and available_mb lt 4096)",
        ] {
            match engine.execute_str(non_pruning_cmd).unwrap() {
                S2Response::FleetResult {
                    queried_hosts,
                    skipped_hosts,
                    peer_outcomes,
                    ..
                } => {
                    assert_eq!(
                        queried_hosts.len(),
                        5,
                        "`{non_pruning_cmd}` must NOT prune any peer, skipped={skipped_hosts:?}"
                    );
                    assert!(skipped_hosts.is_empty(), "`{non_pruning_cmd}` skipped={skipped_hosts:?}");
                    assert_eq!(peer_outcomes.len(), 5);
                }
                other => panic!("expected FleetResult for `{non_pruning_cmd}`, got {other:?}"),
            }
        }

        // Queries that MUST prune ONLY `cpu-only-confirmed` (never partial, stale, or unmeasured GPU!)
        for pruning_cmd in [
            "lan/all memory where medium=vram and available_mb ge 4096",
            "lan/all memory where not (medium ne vram)",
        ] {
            match engine.execute_str(pruning_cmd).unwrap() {
                S2Response::FleetResult {
                    queried_hosts,
                    skipped_hosts,
                    peer_outcomes,
                    failures,
                    ..
                } => {
                    assert!(failures.is_empty());
                    assert_eq!(
                        skipped_hosts,
                        vec!["cpu-only-confirmed"],
                        "`{pruning_cmd}` must prune ONLY conclusively confirmed cpu-only peer"
                    );
                    assert_eq!(
                        queried_hosts,
                        vec![
                            "gpu-confirmed",
                            "unmeasured-gpu",
                            "partial-coverage",
                            "stale-coverage",
                        ]
                    );
                    assert_eq!(peer_outcomes.len(), 5);
                    let skipped_outcome = peer_outcomes
                        .iter()
                        .find(|o| o.host == "cpu-only-confirmed")
                        .unwrap();
                    assert_eq!(skipped_outcome.status, FleetPeerStatus::SkippedByCapability);
                    assert!(skipped_outcome.skip_reason.is_some());

                    // Empty result from `unmeasured-gpu` is Queried with row_count=Some(0), NOT Failed!
                    let empty_outcome = peer_outcomes
                        .iter()
                        .find(|o| o.host == "unmeasured-gpu")
                        .unwrap();
                    assert_eq!(empty_outcome.status, FleetPeerStatus::Queried);
                    assert_eq!(empty_outcome.row_count, Some(0));
                }
                other => panic!("expected FleetResult for `{pruning_cmd}`, got {other:?}"),
            }
        }
    }

    #[test]
    fn s2_04_bounded_fleet_fanout_respects_max_concurrency_and_order() {
        use s2_spec::{CardHealth, CardTrust, CoverageState};

        struct ConcurrencyMeasuringFleet {
            cards: Vec<MachineCard>,
            inflight: AtomicUsize,
            peak: AtomicUsize,
        }

        impl FleetProvider for ConcurrencyMeasuringFleet {
            fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
                Ok(self.cards.clone())
            }
            fn remote_exec(&self, _peer: &MachineCard, _cmd: &str) -> Result<S2Response, S2Error> {
                unreachable!("uses wire_query")
            }
            fn supports_wire_query(&self) -> bool {
                true
            }
            fn remote_wire_query(
                &self,
                peer: &MachineCard,
                _req: &VersionedWireQuery,
            ) -> Result<S2Response, (FleetFailureKind, String)> {
                let active = self.inflight.fetch_add(1, Ordering::AcqRel) + 1;
                self.peak.fetch_max(active, Ordering::AcqRel);
                std::thread::sleep(Duration::from_millis(25));
                self.inflight.fetch_sub(1, Ordering::AcqRel);
                Ok(S2Response::ScalarCount {
                    domain: "memory".into(),
                    count: peer.cpu_cores,
                })
            }
        }

        let cards: Vec<MachineCard> = (0..20)
            .map(|i| MachineCard {
                id: format!("node-{i:02}"),
                address: format!("192.168.1.{}", 10 + i),
                port: 7722,
                os: "linux".into(),
                distro: "Debian".into(),
                arch: "x86_64".into(),
                init: "systemd".into(),
                mode: CardMode::Ro,
                cpu_brand: "CPU".into(),
                cpu_cores: (i + 1) as u64,
                cpu_threads: 8,
                dram_mb: 8_192,
                gpu: "none".into(),
                vram_mb: 0,
                storage_gb: 256,
                storage_buses: "nvme".into(),
                caps: "procfs".into(),
                health: CardHealth::Ok,
                anomalies: 0,
                coverage: CoverageState::Available,
                trust: CardTrust::Ambient,
                https_url: String::new(),
            })
            .collect();

        let fleet = Arc::new(ConcurrencyMeasuringFleet {
            cards,
            inflight: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        });
        let engine = S2Engine::with_fleet(Arc::new(FixtureAdapter), Arc::clone(&fleet) as Arc<dyn FleetProvider>);

        let resp = engine.execute_str("lan/all memory count").unwrap();
        match resp {
            S2Response::FleetResult {
                queried_hosts,
                results,
                failures,
                peer_outcomes,
                ..
            } => {
                assert!(failures.is_empty());
                assert_eq!(queried_hosts.len(), 20);
                assert_eq!(results.len(), 20);
                assert_eq!(peer_outcomes.len(), 20);
                let expected_order: Vec<String> = (0..20).map(|i| format!("node-{i:02}")).collect();
                assert_eq!(queried_hosts, expected_order);
                let result_hosts: Vec<String> = results.iter().map(|r| r.host.clone()).collect();
                assert_eq!(result_hosts, expected_order);
            }
            other => panic!("expected FleetResult, got {other:?}"),
        }

        let peak = fleet.peak.load(Ordering::Acquire);
        assert!(
            peak <= DEFAULT_FLEET_MAX_CONCURRENCY,
            "peak concurrency {peak} exceeded DEFAULT_FLEET_MAX_CONCURRENCY ({DEFAULT_FLEET_MAX_CONCURRENCY})"
        );
        assert!(peak >= 2, "expected concurrent fan-out (peak={peak})");
    }

    #[test]
    fn s2_04_per_host_vs_global_ordering_limits_aggregation_and_rejections() {
        use s2_spec::{CardHealth, CardTrust, CoverageState, RawMemoryPoolAtom};

        struct OrderingFleet;

        impl FleetProvider for OrderingFleet {
            fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
                let mk = |id: &str| MachineCard {
                    id: id.into(),
                    address: "127.0.0.1".into(),
                    port: 7722,
                    os: "linux".into(),
                    distro: "Debian".into(),
                    arch: "x86_64".into(),
                    init: "systemd".into(),
                    mode: CardMode::Ro,
                    cpu_brand: "CPU".into(),
                    cpu_cores: 8,
                    cpu_threads: 16,
                    dram_mb: 32_768,
                    gpu: "GPU".into(),
                    vram_mb: 16_384,
                    storage_gb: 512,
                    storage_buses: "nvme".into(),
                    caps: "procfs".into(),
                    health: CardHealth::Ok,
                    anomalies: 0,
                    coverage: CoverageState::Available,
                    trust: CardTrust::Ambient,
                    https_url: String::new(),
                };
                // Intentionally unsorted discovery order (`peer-b` before `peer-a`) to verify tie-break determinism!
                Ok(vec![mk("peer-b"), mk("peer-a"), mk("peer-c")])
            }
            fn remote_exec(&self, _peer: &MachineCard, _cmd: &str) -> Result<S2Response, S2Error> {
                unreachable!("uses wire_query")
            }
            fn supports_wire_query(&self) -> bool {
                true
            }
            fn remote_wire_query(
                &self,
                peer: &MachineCard,
                req: &VersionedWireQuery,
            ) -> Result<S2Response, (FleetFailureKind, String)> {
                let pools = match peer.id.as_str() {
                    "peer-a" => vec![
                        MemoryPool::from_atom(RawMemoryPoolAtom {
                            id: "a-tie".into(),
                            name: "A Tie".into(),
                            medium: s2_spec::MemoryMedium::vram,
                            adapter: "gpu-a".into(),
                            total_mb: 16_384,
                            used_mb: 4_384,
                            available_mb: 12_000,
                        }),
                        MemoryPool::from_atom(RawMemoryPoolAtom {
                            id: "a-low".into(),
                            name: "A Low".into(),
                            medium: s2_spec::MemoryMedium::vram,
                            adapter: "gpu-a".into(),
                            total_mb: 8_192,
                            used_mb: 6_192,
                            available_mb: 2_000,
                        }),
                    ],
                    "peer-b" => vec![MemoryPool::from_atom(RawMemoryPoolAtom {
                        id: "b-tie".into(),
                        name: "B Tie".into(),
                        medium: s2_spec::MemoryMedium::vram,
                        adapter: "gpu-b".into(),
                        total_mb: 16_384,
                        used_mb: 4_384,
                        available_mb: 12_000,
                    })],
                    "peer-c" => vec![MemoryPool::from_atom(RawMemoryPoolAtom {
                        id: "c-top".into(),
                        name: "C Top".into(),
                        medium: s2_spec::MemoryMedium::vram,
                        adapter: "gpu-c".into(),
                        total_mb: 24_576,
                        used_mb: 4_576,
                        available_mb: 20_000,
                    })],
                    _ => Vec::new(),
                };
                finish_wire_query(
                    CanonicalDomain::Memory,
                    Archetype::pool_and_claims,
                    &pools,
                    req.wire_query.clone(),
                    req.details,
                )
                .map_err(|e| (classify_s2_error_for_fleet(&e), e.to_string()))
            }
        }

        let engine = S2Engine::with_fleet(Arc::new(FixtureAdapter), Arc::new(OrderingFleet));

        // 1. Default PerHost scope: each peer applies `take 1`, no global aggregation
        match engine
            .execute_str("lan/all memory orderby available_mb desc take 1")
            .unwrap()
        {
            S2Response::FleetResult {
                scope,
                results,
                aggregation,
                ..
            } => {
                assert_eq!(scope, FleetOrderScope::PerHost);
                assert!(aggregation.is_none());
                assert_eq!(results.len(), 3);
                for r in &results {
                    if let S2Response::QueryResult { count, .. } = r.response {
                        assert_eq!(count, 1);
                    }
                }
            }
            other => panic!("expected FleetResult, got {other:?}"),
        }

        // 2. Global scope with orderby desc + take 2 + select omitting sort field (`available_mb`)
        // Expected global order: `c-top` (20000), then tie between `peer-a` (`a-tie`, 12000) and `peer-b` (`b-tie`, 12000)
        // Deterministic host tie-break MUST place `a-tie` (peer-a) BEFORE `b-tie` (peer-b)!
        match engine
            .execute_str("lan/all global memory orderby available_mb desc take 2 select id,adapter")
            .unwrap()
        {
            S2Response::FleetResult {
                scope,
                aggregation: Some(agg),
                ..
            } => {
                assert_eq!(scope, FleetOrderScope::Global);
                assert_eq!(agg.scope, FleetOrderScope::Global);
                assert_eq!(agg.total_rows, 4);
                assert_eq!(agg.returned_rows, 2);
                assert_eq!(agg.rows.len(), 2);
                assert_eq!(agg.rows[0]["id"], "c-top");
                assert_eq!(agg.rows[1]["id"], "a-tie");
                // Injected sort field (`available_mb`) MUST be stripped from final projection!
                assert!(agg.rows[0].get("available_mb").is_none());
                assert!(agg.rows[1].get("available_mb").is_none());
            }
            other => panic!("expected global FleetResult with aggregation, got {other:?}"),
        }

        // 3. Global skip + take with orderby
        match engine
            .execute_str("lan/all global memory orderby available_mb desc skip 1 take 2 select id")
            .unwrap()
        {
            S2Response::FleetResult {
                aggregation: Some(agg),
                ..
            } => {
                assert_eq!(agg.returned_rows, 2);
                assert_eq!(agg.rows[0]["id"], "a-tie");
                assert_eq!(agg.rows[1]["id"], "b-tie");
            }
            other => panic!("expected global skip+take FleetResult, got {other:?}"),
        }

        // 4. Global count & exists
        match engine.execute_str("lan/all global memory count").unwrap() {
            S2Response::FleetResult {
                aggregation: Some(agg),
                ..
            } => {
                assert_eq!(agg.count, Some(4));
            }
            other => panic!("expected global count aggregation, got {other:?}"),
        }
        match engine
            .execute_str("lan/all global memory where available_mb ge 15000 exists")
            .unwrap()
        {
            S2Response::FleetResult {
                aggregation: Some(agg),
                ..
            } => {
                assert_eq!(agg.exists, Some(true));
            }
            other => panic!("expected global exists aggregation, got {other:?}"),
        }
        match engine
            .execute_str("lan/all global memory where available_mb ge 99999 exists")
            .unwrap()
        {
            S2Response::FleetResult {
                aggregation: Some(agg),
                ..
            } => {
                assert_eq!(agg.exists, Some(false));
            }
            other => panic!("expected global false exists aggregation, got {other:?}"),
        }

        // 5. Unsupported global combinations MUST be rejected explicitly with S2Error::Query
        for unsupported in [
            "lan/all global devices having exports where domain=memory",
            "lan/all global memory skip 1 take 2",
            "lan/all global doctor",
        ] {
            let err = engine
                .execute_str(unsupported)
                .expect_err(&format!("`{unsupported}` must be rejected"));
            assert!(
                matches!(err, S2Error::Query { .. }),
                "expected S2Error::Query for `{unsupported}`, got {err:?}"
            );
        }
    }

    #[test]
    fn s2_05_workload_command_parser_ask_and_local_evaluation() {
        // 1. Local & fleet parsing (both `suitable` and `recommend` aliases)
        let cmd = parse_command_str(
            "lan/all suitable inference vram=12GiB ram=16GiB max_age=5m split=true allow_unverified=true",
        )
        .unwrap();
        match cmd {
            S2Command::WorkloadRecommend { target_host, spec } => {
                assert_eq!(target_host, "all");
                assert_eq!(spec.profile, WorkloadProfile::Inference);
                assert_eq!(spec.min_vram_mb, Some(12 * 1024));
                assert_eq!(spec.min_ram_mb, Some(16 * 1024));
                assert_eq!(spec.max_evidence_age_secs, 300);
                assert!(spec.allow_multi_gpu_split);
                assert!(!spec.require_verified);
            }
            other => panic!("expected WorkloadRecommend, got {other:?}"),
        }

        let local_cmd =
            parse_command_str("recommend build cores=8 ram=16GiB disk=20GiB max_age=45").unwrap();
        match local_cmd {
            S2Command::WorkloadRecommend { target_host, spec } => {
                assert_eq!(target_host, "this");
                assert_eq!(spec.profile, WorkloadProfile::Build);
                assert_eq!(spec.min_cpu_cores, Some(8));
                assert_eq!(spec.min_ram_mb, Some(16 * 1024));
                assert_eq!(spec.min_disk_mb, Some(20 * 1024));
                assert_eq!(spec.max_evidence_age_secs, 45);
                assert!(spec.require_verified);
            }
            other => panic!("expected WorkloadRecommend, got {other:?}"),
        }

        let peer_cmd = parse_command_str("lan/peer-a recommend encoding vram=4GiB").unwrap();
        match peer_cmd {
            S2Command::WorkloadRecommend { target_host, spec } => {
                assert_eq!(target_host, "peer-a");
                assert_eq!(spec.profile, WorkloadProfile::Encoding);
                assert_eq!(spec.min_vram_mb, Some(4 * 1024));
            }
            other => panic!("expected WorkloadRecommend, got {other:?}"),
        }

        // Invalid syntax produces clear S2Error::Parse
        for bad in [
            "suitable",
            "suitable bogus",
            "suitable inference vram=abc",
            "suitable inference unknown=1",
            "suitable inference baretoken",
            "lan/all suitable inference max_age=notaduration",
            "lan/all suitable inference split=maybe",
        ] {
            let err = parse_command_str(bad).expect_err(&format!("expected parse err for `{bad}`"));
            assert!(
                matches!(err, S2Error::Parse { .. }),
                "expected S2Error::Parse for `{bad}`, got {err:?}"
            );
        }

        // 2. Local standalone evaluation (`target="this"`) does not require Koi
        let engine = S2Engine::new(Arc::new(FixtureAdapter));
        let mut spec = WorkloadSpec::for_profile(WorkloadProfile::Inference);
        spec.min_vram_mb = Some(8 * 1024);
        spec.min_ram_mb = Some(8 * 1024);
        let report = engine
            .recommend_workload_at("this", spec, 1_750_000_000_000)
            .unwrap();
        assert!(report.read_only);
        assert_eq!(report.target, "this");
        assert_eq!(report.candidates.len(), 1);
        assert_eq!(report.observed_at_ms, 1_750_000_000_000);
        // FixtureAdapter has 24 GiB RTX 4090 (18 GiB free) + 64 GiB DRAM (~40 GiB free)
        assert!(report.recommended_host.is_some());
        assert_eq!(report.candidates[0].decision, WorkloadDecision::Recommend);

        // 3. `ask()` resolves workload queries cleanly without regressing `gpu vram`
        let ask_workload = engine.ask("which machine is suitable for inference workload");
        assert!(
            ask_workload.matches[0].cli.contains("suitable inference"),
            "expected workload recommendation #1, got: {:?}",
            ask_workload.matches
        );
        let ask_vram = engine.ask("gpu vram");
        assert_eq!(ask_vram.matches[0].cli, "s2 memory where medium=vram");
    }

    #[tokio::test]
    async fn console_reads_vts_formats_reconciliation_and_watch_stream() {
        use futures_util::StreamExt;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        let engine = Arc::new(S2Engine::new(Arc::new(FixtureAdapter)));

        // 1. Bare moniker `console`, `tty`, and slash-keyed `console/tty1` / `console/tty2`
        for cmd in ["console", "tty", "console/tty1"] {
            match engine.execute_str(cmd).unwrap() {
                S2Response::NamespaceRead(rep) => {
                    assert_eq!(rep.sensitivity, NamespaceSensitivity::Secret);
                    match rep.value {
                        NamespaceValue::ConsoleScreen(screen) => {
                            assert_eq!(screen.id, "tty1");
                            assert_eq!(screen.cols, 80);
                            assert_eq!(screen.rows, 25);
                            assert!(screen.unicode);
                            assert!(screen.has_color);
                            assert!(screen.plain_text().contains("node-zero login:"));
                            assert!(screen.ansi_text().contains("\x1b["));
                        }
                        other => panic!("expected ConsoleScreen for `{cmd}`, got {other:?}"),
                    }
                }
                other => panic!("expected NamespaceRead for `{cmd}`, got {other:?}"),
            }
        }

        match engine.execute_str("console/tty2").unwrap() {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.console/tty2");
                match rep.value {
                    NamespaceValue::ConsoleScreen(screen) => {
                        assert_eq!(screen.id, "tty2");
                        assert!(!screen.active);
                    }
                    other => panic!("expected ConsoleScreen for tty2, got {other:?}"),
                }
            }
            other => panic!("expected NamespaceRead for tty2, got {other:?}"),
        }

        // 2. LinqR collection query on `console.vts`
        match engine
            .execute_str("console.vts where active=true select id,cols,rows,unicode,readable")
            .unwrap()
        {
            S2Response::QueryResult {
                domain,
                count,
                rows,
                ..
            } => {
                assert_eq!(domain, "system.console.vts");
                assert_eq!(count, 1);
                assert_eq!(rows[0]["id"], "tty1");
                assert_eq!(rows[0]["cols"], 80);
                assert_eq!(rows[0]["rows"], 25);
                assert_eq!(rows[0]["unicode"], true);
                assert_eq!(rows[0]["readable"], true);
            }
            other => panic!("expected QueryResult for console.vts, got {other:?}"),
        }

        // 3. Format negotiation: `as text/plain`, `as text/x-ansi`, `as image/png`
        match engine.execute_str("console as text/plain").unwrap() {
            S2Response::NamespaceRead(rep) => match rep.value {
                NamespaceValue::Blob {
                    mime,
                    text,
                    raw_bytes,
                    ..
                } => {
                    assert_eq!(mime, "text/plain; charset=utf-8");
                    let body = text.expect("plain text");
                    assert!(body.contains("node-zero login:"));
                    assert!(!body.contains("\x1b["));
                    assert_eq!(raw_bytes, body.as_bytes());
                }
                other => panic!("expected text/plain Blob, got {other:?}"),
            },
            other => panic!("expected NamespaceRead, got {other:?}"),
        }

        match engine.execute_str("console as text/x-ansi").unwrap() {
            S2Response::NamespaceRead(rep) => match rep.value {
                NamespaceValue::Blob {
                    mime,
                    text,
                    raw_bytes,
                    ..
                } => {
                    assert_eq!(mime, "text/x-ansi; charset=utf-8");
                    let body = text.expect("ansi text");
                    assert!(body.contains("\x1b[92;40m"));
                    assert_eq!(raw_bytes, body.as_bytes());
                }
                other => panic!("expected text/x-ansi Blob, got {other:?}"),
            },
            other => panic!("expected NamespaceRead, got {other:?}"),
        }

        match engine.execute_str("console as image/png").unwrap() {
            S2Response::NamespaceRead(rep) => match rep.value {
                NamespaceValue::Blob {
                    mime,
                    preview,
                    raw_bytes,
                    ..
                } => {
                    assert_eq!(mime, "image/png");
                    assert!(preview.contains("console tty1"));
                    assert!(
                        raw_bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
                        "expected valid PNG magic header"
                    );
                }
                other => panic!("expected image/png Blob, got {other:?}"),
            },
            other => panic!("expected NamespaceRead, got {other:?}"),
        }

        // 4. `reconcile_namespace_descriptors` links `priv-tty-console` setup item to `system.console`
        let setup_item = s2_spec::SetupCheckItem {
            id: "priv-tty-console".into(),
            category: SetupCategory::privileges,
            title: "TTY virtual console read access (/dev/vcsa*)".into(),
            status: s2_spec::SetupItemStatus::action_needed,
            auto_applicable: true,
            requires_elevation: true,
            elevation_tool: "sudo".into(),
            detected_detail: "caller not in tty group".into(),
            impact_without: "cannot read /dev/vcsa*".into(),
            unlocks: "system.console".into(),
            native_commands: vec!["sudo usermod -aG tty user".into()],
            config_snippet: None,
        };
        let setup_report = SetupReport::from_items(
            "linux-box".into(),
            "linux".into(),
            "Linux".into(),
            "systemd".into(),
            "linux/procfs".into(),
            "alice".into(),
            false,
            vec![setup_item],
        );
        let reconciled = reconcile_namespace_descriptors(
            s2_spec::console_descriptors("linux/vcsa+vcsu", true, None, None),
            &CapabilityPolicy::default(),
            Some(&setup_report),
            TrustRing::Local,
            false,
        );
        let console_desc = reconciled
            .iter()
            .find(|d| d.namespace == "system.console")
            .expect("system.console descriptor");
        assert_eq!(
            console_desc.availability.setup_item_id.as_deref(),
            Some("priv-tty-console")
        );

        // 5. `ask` resolves virtual console intent
        let ask_console = engine.ask("linux tty console text screen");
        assert!(
            ask_console.matches.iter().any(|m| m.cli == "s2 console"),
            "expected s2 console in ask matches: {:?}",
            ask_console.matches
        );

        // 6. `watch_console_stream`: initial full frame + zero duplicate frames on idle console
        let cmd = parse_command_str("watch console every 100ms within 320ms").unwrap();
        let spec = match cmd {
            S2Command::Watch(s) => s,
            other => panic!("expected Watch command, got {other:?}"),
        };
        assert_eq!(
            spec.console.as_ref().map(|c| c.policy_namespace()),
            Some("system.console".to_owned())
        );
        let diffs: Vec<_> = watch_console_stream(Arc::clone(&engine), spec)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            diffs.len(),
            1,
            "idle console must emit exactly 1 initial full frame and 0 duplicates"
        );
        assert!(diffs[0].full);
        assert_eq!(diffs[0].seq, 1);
        assert_eq!(diffs[0].id, "tty1");

        // 7. Stateful mutating console emits initial full frame, skips identical tick, then emits incremental diff
        struct ChangingConsoleAdapter {
            polls: AtomicUsize,
        }
        impl PlatformAdapter for ChangingConsoleAdapter {
            fn info(&self) -> AdapterInfo {
                FixtureAdapter.info()
            }
            fn host_facts(&self) -> Result<HostFacts, S2Error> {
                FixtureAdapter.host_facts()
            }
            fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
                FixtureAdapter.memory_pools()
            }
            fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
                FixtureAdapter.storage_volumes()
            }
            fn devices(&self) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
                FixtureAdapter.devices()
            }
            fn services(&self, pk: Option<&str>) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
                FixtureAdapter.services(pk)
            }
            fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
                FixtureAdapter.processes()
            }
            fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
                FixtureAdapter.sockets()
            }
            fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
                FixtureAdapter.metrics()
            }
            fn service_verb(
                &self,
                id: &str,
                verb: s2_spec::ServiceVerb,
                dry_run: bool,
            ) -> Result<MutationReceipt, S2Error> {
                FixtureAdapter.service_verb(id, verb, dry_run)
            }
            fn namespace_console_screen(
                &self,
                _vt_key: Option<&str>,
            ) -> Result<s2_spec::ConsoleScreen, S2Error> {
                let n = self.polls.fetch_add(1, Ordering::SeqCst);
                let line1 = if n < 2 {
                    "booting...".to_owned()
                } else {
                    "ready!".to_owned()
                };
                Ok(s2_spec::ConsoleScreen {
                    id: "tty1".into(),
                    index: 1,
                    active: true,
                    cols: 40,
                    rows: 2,
                    cursor_x: 0,
                    cursor_y: 1,
                    unicode: true,
                    has_color: false,
                    lines: vec!["header".into(), line1],
                    ansi_lines: Vec::new(),
                    observed_at_ms: 1000 + n as u64 * 100,
                })
            }
        }

        let changing_engine = Arc::new(S2Engine::new(Arc::new(ChangingConsoleAdapter {
            polls: AtomicUsize::new(0),
        })));
        let mut change_spec = WatchSpec::for_console(ConsoleWatchTarget {
            vt_key: Some("tty1".into()),
        });
        change_spec.interval = Duration::from_millis(100);
        change_spec.take = Some(2);
        change_spec.within = Some(Duration::from_secs(2));
        let changed_diffs: Vec<_> = watch_console_stream(changing_engine, change_spec)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(changed_diffs.len(), 2);
        assert!(changed_diffs[0].full);
        assert_eq!(changed_diffs[0].changed_lines.len(), 2);
        assert!(!changed_diffs[1].full);
        assert_eq!(changed_diffs[1].changed_lines.len(), 1);
        assert_eq!(changed_diffs[1].changed_lines[0].row, 1);
        assert_eq!(changed_diffs[1].changed_lines[0].text, "ready!");
    }

    #[test]
    fn system_name_get_set_moniker_noop_validation_and_ask() {
        let engine = S2Engine::new(Arc::new(FixtureAdapter));

        // 1. Capabilities include `system.name` with moniker `hostname` and elevation_required = true
        let caps = engine.adapter.namespace_capabilities();
        let desc = caps
            .iter()
            .find(|d| d.namespace == "system.name")
            .expect("system.name capability descriptor");
        assert_eq!(desc.monikers, "hostname");
        assert_eq!(desc.access, NamespaceAccess::Rw);
        assert_eq!(desc.sensitivity, NamespaceSensitivity::Privileged);
        assert!(desc.elevation_required);
        assert_eq!(desc.backend, "fixture/hostname");

        // 2. `get system.name`, `get hostname`, bare `system.name`, bare `hostname`
        for cmd in ["get system.name", "get hostname", "system.name", "hostname"] {
            let resp = engine.execute_str(cmd).expect(cmd);
            match resp {
                S2Response::NamespaceRead(rep) => {
                    assert_eq!(rep.namespace, "system.name");
                    assert_eq!(rep.kind, NamespaceKind::Property);
                    assert_eq!(rep.access, NamespaceAccess::Rw);
                    assert_eq!(rep.sensitivity, NamespaceSensitivity::Privileged);
                    assert_eq!(
                        rep.value,
                        NamespaceValue::String {
                            value: "node-zero".into()
                        }
                    );
                }
                other => panic!("expected NamespaceRead for `{cmd}`, got {other:?}"),
            }
        }

        // 3. `set system.name new-node --dry-run` and moniker `set hostname new-node --dry-run`
        for cmd in [
            "set system.name new-node --dry-run",
            "set hostname new-node --dry-run",
        ] {
            let resp = engine.execute_str(cmd).expect(cmd);
            match resp {
                S2Response::NamespaceReceipt(rec) => {
                    assert_eq!(rec.namespace, "system.name");
                    assert_eq!(rec.verb, "set");
                    assert!(rec.dry_run);
                    assert_eq!(rec.outcome, "planned_dry_run");
                    assert!(rec.elevation_required);
                    assert_eq!(rec.previous, Some(serde_json::json!("node-zero")));
                    assert_eq!(rec.current, Some(serde_json::json!("new-node")));
                    assert_eq!(rec.inspect_cmd.as_deref(), Some("s2 get system.name"));
                    assert!(rec.native_action.is_some());
                    assert!(rec.message.contains("mDNS"));
                }
                other => panic!("expected NamespaceReceipt for `{cmd}`, got {other:?}"),
            }
        }

        // 4. No-op detection when hostname already matches
        let noop_live = engine
            .execute_str("set system.name node-zero")
            .expect("no-op live set");
        match noop_live {
            S2Response::NamespaceReceipt(rec) => {
                assert!(!rec.dry_run);
                assert_eq!(rec.outcome, "no_op");
                assert_eq!(rec.previous, Some(serde_json::json!("node-zero")));
                assert_eq!(rec.current, Some(serde_json::json!("node-zero")));
            }
            other => panic!("expected NamespaceReceipt, got {other:?}"),
        }
        let noop_dry = engine
            .execute_str("set system.name node-zero --dry-run")
            .expect("no-op dry-run");
        match noop_dry {
            S2Response::NamespaceReceipt(rec) => {
                assert!(rec.dry_run);
                assert_eq!(rec.outcome, "planned_dry_run");
            }
            other => panic!("expected NamespaceReceipt, got {other:?}"),
        }

        // 5. Invalid hostnames rejected cleanly (RFC-1123 + shell metacharacters + extra args)
        for bad_cmd in [
            "set system.name \"bad;rm -rf /\" --dry-run",
            "set system.name \"-bad\" --dry-run",
            "set system.name -bad",
            "set system.name a.b",
            "set system.name bad- --dry-run",
            "set system.name foo bar --dry-run",
        ] {
            let err = engine
                .execute_str(bad_cmd)
                .expect_err(&format!("expected invalid hostname `{bad_cmd}` to fail"));
            assert!(
                matches!(err, S2Error::Query { .. } | S2Error::Parse { .. }),
                "unexpected error variant for `{bad_cmd}`: {err:?}"
            );
        }

        // 6. `ask` resolves hostname / rename intents
        for query in [
            "rename host",
            "hostname",
            "system.name",
            "change machine name",
        ] {
            let res = engine.ask(query);
            assert!(
                res.matches
                    .iter()
                    .any(|m| m.cli.contains("system.name") || m.intent.contains("system.name")),
                "expected system.name in ask matches for `{query}`: {:?}",
                res.matches
            );
        }
    }

    #[test]
    fn slice1_power_session_substrate_and_wol_end_to_end() {
        let engine = S2Engine::new(Arc::new(FixtureAdapter));

        // 1. Power status, reboot_required, and WoL NICs
        match engine.execute_str("get power").unwrap() {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.power");
                match rep.value {
                    NamespaceValue::Subtree { entries } => {
                        assert_eq!(entries["reboot_required"], serde_json::json!(true));
                        assert_eq!(entries["supports_suspend"], serde_json::json!(true));
                        assert!(entries["wol_nics"].as_array().is_some_and(|a| !a.is_empty()));
                    }
                    other => panic!("expected Subtree, got {other:?}"),
                }
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }
        assert!(matches!(
            engine.execute_str("get power.reboot_required").unwrap(),
            S2Response::NamespaceRead(_)
        ));
        assert!(matches!(
            engine.execute_str("get power.wol").unwrap(),
            S2Response::NamespaceRead(_)
        ));

        // 2. Power dry-run actions (reboot, shutdown, suspend, cancel, wake by cached hostname)
        for cmd in [
            "run power.reboot delay=15s --dry-run",
            "run power.shutdown delay=5s --dry-run",
            "run power.suspend --dry-run",
            "run power.cancel --dry-run",
            "run power.wake node-zero --dry-run",
            "run power.wake aa:bb:cc:dd:ee:01 --dry-run",
        ] {
            match engine.execute_str(cmd).expect(cmd) {
                S2Response::NamespaceReceipt(rec) => {
                    assert!(rec.dry_run, "{cmd}");
                    assert_eq!(rec.outcome, "planned_dry_run", "{cmd}");
                }
                other => panic!("expected NamespaceReceipt for `{cmd}`, got {other:?}"),
            }
        }

        // 3. Session uptime & session.lock
        match engine.execute_str("get session.uptime").unwrap() {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.session.uptime");
                match rep.value {
                    NamespaceValue::Subtree { entries } => {
                        assert_eq!(entries["active"], serde_json::json!(true));
                        assert_eq!(entries["user"], serde_json::json!("alice"));
                        assert_eq!(entries["uptime_secs"], serde_json::json!(3720));
                    }
                    other => panic!("expected Subtree, got {other:?}"),
                }
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }
        assert!(matches!(
            engine.execute_str("run session.lock --dry-run").unwrap(),
            S2Response::NamespaceReceipt(_)
        ));

        // 4. Substrate metadata, uptime, and restart
        match engine.execute_str("get substrate").unwrap() {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.substrate");
                match rep.value {
                    NamespaceValue::Subtree { entries } => {
                        assert_eq!(
                            entries["init_supervisor"],
                            serde_json::json!("fixture-supervisor (s2)")
                        );
                        assert_eq!(entries["restart_supported"], serde_json::json!(true));
                    }
                    other => panic!("expected Subtree, got {other:?}"),
                }
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }
        assert!(matches!(
            engine.execute_str("run substrate.restart --dry-run").unwrap(),
            S2Response::NamespaceReceipt(_)
        ));
    }

    #[test]
    fn slice2_fleet_scope_packages_and_system_update_end_to_end() {
        let engine = S2Engine::new(Arc::new(FixtureAdapter));

        // 1. `fleet/<target>` canonical prefix parses identically to `lan/<target>`
        assert_eq!(
            parse_command_str("fleet/all run update.run --dry-run").unwrap(),
            S2Command::FleetExec {
                target_host: "all".into(),
                inner_cmd: "run update.run --dry-run".into(),
            }
        );
        assert_eq!(
            parse_command_str("fleet/test-popos packages.updates").unwrap(),
            S2Command::FleetExec {
                target_host: "test-popos".into(),
                inner_cmd: "packages.updates".into(),
            }
        );

        // 2. Full Shell-Native LINQ on `system.packages` and `system.packages.updates`
        match engine.execute_str("packages where name ~ open").unwrap() {
            S2Response::QueryResult { rows, .. } => {
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0]["name"], "openssl");
                assert_eq!(rows[0]["security"], true);
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }
        match engine.execute_str("packages.updates where security=true").unwrap() {
            S2Response::QueryResult { rows, .. } => {
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0]["id"], "apt:openssl");
            }
            other => panic!("expected QueryResult, got {other:?}"),
        }

        // 3. `get packages.managers` & `get update`
        assert!(matches!(
            engine.execute_str("get packages.managers").unwrap(),
            S2Response::NamespaceRead(_)
        ));
        match engine.execute_str("get update").unwrap() {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.update");
                match rep.value {
                    NamespaceValue::Subtree { entries } => {
                        assert_eq!(entries["auto_update_enabled"], serde_json::json!(true));
                        assert_eq!(entries["pending_software_count"], serde_json::json!(1));
                        assert_eq!(entries["supports_run"], serde_json::json!(true));
                    }
                    other => panic!("expected Subtree, got {other:?}"),
                }
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }

        // 4. Dry-run package & update actions
        for cmd in [
            "run packages.refresh --dry-run",
            "run packages.upgrade --dry-run",
            "run packages.install ripgrep --dry-run",
            "run packages.remove ripgrep --dry-run",
            "run update.check --dry-run",
            "run update.run scope=software --dry-run",
        ] {
            match engine.execute_str(cmd).expect(cmd) {
                S2Response::NamespaceReceipt(rec) => {
                    assert!(rec.dry_run, "{cmd}");
                    assert_eq!(rec.outcome, "planned_dry_run", "{cmd}");
                }
                other => panic!("expected NamespaceReceipt for `{cmd}`, got {other:?}"),
            }
        }

        // 5. `watch update` parses cleanly as a WatchRequired(NamespaceWatchTarget)
        match parse_command_str("watch update").unwrap() {
            S2Command::Watch(spec) => {
                assert_eq!(
                    spec.namespace.as_ref().map(|n| n.canonical.as_str()),
                    Some("system.update")
                );
            }
            other => panic!("expected Watch, got {other:?}"),
        }

        // 6. UpdateJobManager single-flight execution & log tailing
        let mgr = UpdateJobManager::new();
        let started = mgr
            .start_job(s2_spec::UpdateScope::All, "Starting test update", |h| {
                h.set_phase("applying", "Upgrading 1 package", Some(50));
                h.push_log("upgraded openssl 3.0.13 -> 3.0.14");
                h.finish_ok("Completed cleanly", false);
            })
            .expect("should start job");
        assert!(started.job_id.starts_with("upd-"));
        for _ in 0..40 {
            if !mgr.is_running() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let final_snap = mgr.snapshot().expect("snapshot present");
        assert_eq!(final_snap.state, "completed");
        assert_eq!(final_snap.progress_pct, Some(100));
        assert_eq!(final_snap.log_tail.len(), 1);

        // 7. JSON round-trip of S2Response::NamespaceRead & DescribeNamespace must NEVER emit duplicate `kind`!
        for cmd in ["get power", "get update", "get session.uptime", "describe power"] {
            let resp = engine.execute_str(cmd).expect(cmd);
            let json = serde_json::to_string(&resp).expect("serialize S2Response");
            let parsed: S2Response = serde_json::from_str(&json)
                .unwrap_or_else(|e| panic!("S2Response JSON round-trip failed for `{cmd}`: {e}\njson={json}"));
            assert_eq!(parsed, resp, "round-trip mismatch for `{cmd}`");
        }
    }
}
