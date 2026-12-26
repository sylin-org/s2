#![forbid(unsafe_code)]

pub mod adapter;
pub mod ask;
pub mod codec;
#[cfg(feature = "media")]
pub mod display;
#[cfg(feature = "media")]
pub mod dsp;
#[cfg(feature = "media")]
pub mod fmp4;
#[cfg(feature = "history")]
pub mod history;
pub mod linq_parser;
pub mod mcp;
#[path = "pipeline/model.rs"]
pub mod pipeline_model;
pub mod operator;
#[cfg(feature = "media")]
pub mod pipeline;
mod suggestions;
pub mod diagnostics;
pub mod battery;
mod resource_models;
mod resources;
mod evidence;
mod transitions;
mod gaps;
mod conditions;
mod readiness;
pub mod watch;

mod doctor_exec;
#[cfg(feature = "fleet")]
mod fleet_exec;
mod namespace_exec;
pub mod permits;
mod query_exec;
mod workload_exec;

#[cfg(feature = "media")]
pub use adapter::{AudioEncoderSession, EncodedAudioChunk, EncodedVideoChunk, MediaFileOpenOptions, MediaFileProbe, MediaFilePacket, MediaFileReaderSession, VideoEncoderSession, VideoEncodeOptions};
pub use adapter::{
    DomainAuditResult, FixtureAdapter,
    FixtureFleetProvider, FleetProvider, HardwareAccel, HostAuditBundle, HostFacts,
    NoopFleetProvider, PlatformAdapter, S2Error,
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
#[cfg(feature = "media")]
pub use display::{
    DisplayCaptureHub, DisplayCaptureSession, DisplayCaptureSubscription, DisplayHubKey,
    DisplayStreamPacket, EncodedDisplayImage, RawDisplayImage, ScreenPhysicsTracker,
    decode_png_rgb24, encode_base64, encode_display_with_ladder, encode_png_deflate_gray,
    encode_png_deflate_rgb, encode_png_gray, encode_png_rgb, resize_rgb_aspect, rgb_to_gray,
};
#[cfg(feature = "media")]
pub use dsp::{
    AudioCaptureInfo, AudioTapHub, AudioTapSubscription, BeatDetector, FFT_SIZE, RawAudioChunk,
    SpectrumProcessor, TapKey, compute_spectral_summary, fft_512_magnitudes,
    is_recoverable_audio_error, quantize_magnitudes,
};
#[cfg(feature = "fleet")]
pub use fleet_exec::parse_fleet_scope_prefix;
#[cfg(feature = "media")]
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
#[cfg(feature = "media")]
pub use pipeline::{
    ActiveTapSummary, CanonicalPipelineSource, FILE_IMAGE_POLL_INTERVAL, MediaPipelineChunk,
    MediaPipelineHub, MediaPipelineSubscription, PipelineKey, PipelineSource, PipelineSpec,
    SignalKind, SignalSet, decode_ppm_p6_bytes, decode_ppm_p6_file, default_pipeline_audio_gain,
    default_pipeline_video_interval, normalize_file_path, open_wav_media_reader, probe_wav_file,
    stream_file_image_raw, validate_pipeline_slots,
};
#[cfg(feature = "media")]
pub use watch::{stream_audio_spectrum, stream_display_capture, stream_display_raw};
pub use watch::{
    ConsoleWatchTarget, DisplayWatchTarget, NamespaceWatchTarget, SpectrumWatchTarget, WatchSpec,
    default_console_watch_interval, default_display_watch_interval, default_spectrum_interval,
    default_system_events_interval, default_watch_interval, stream_namespace_events, stream_system_events,
    stream_watch, watch_console_stream,
};

use futures_core::Stream;
use linqr::entity::{Queryable, Schema};
use linqr_wire::{WireLimits, WireQuery};
use query_exec::finish_typed_wire_query;
use s2_spec::{
    AdapterInfo, AudioDirection, CanonicalDomain, CapabilityPolicy, CardMode, DisplayCaptureOptions,
    DoctorReport, DomainDescriptor, ExplainReport, FleetAggregation, FleetFailureKind,
    FleetOrderScope, FleetPeerOutcome, HostDiff, HostSnapshot, KoiSpaceSummary, MachineCard,
    MutationReceipt, NamespaceAccess, NamespaceDescriptor, NamespaceKind, NamespacePath,
    NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity, NamespaceValue, PolicyVerb,
    ReceiptOutcome, S2StreamEvent, SetupCategory, SetupReport, SubstrateOverview, ThisRollup,
    TrustRing, describe_overview,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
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
        #[serde(default,skip_serializing_if="Option::is_none")]
        evidence: Option<Box<s2_spec::ObservationEvidence>>,
        applied_wire_query: WireQuery,
    },
    QueryPage {
        domain: String,
        archetype: String,
        total_unfiltered: usize,
        rows: Vec<Value>,
        details: bool,
        next_cursor: Option<String>,
        has_more: bool,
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
#[derive(Clone)]
pub struct S2Engine {
    #[cfg(feature = "history")]
    history: Option<Arc<history::History>>,
    watch_hubs: Arc<watch::WatchHubs>,
    caller_ring: TrustRing,
    caller_read_only: bool,
    adapter: Arc<dyn PlatformAdapter>,
    fleet: Arc<dyn FleetProvider>,
    policy: Arc<RwLock<CapabilityPolicy>>,
    #[cfg(feature = "media")]
    audio_tap_hub: Arc<AudioTapHub>,
    #[cfg(feature = "media")]
    display_capture_hub: Arc<DisplayCaptureHub>,
    #[cfg(feature = "media")]
    media_pipeline_hub: Arc<MediaPipelineHub>,
    wol_cache: Arc<WolCache>,
    observations: Arc<evidence::History>,
    transition_samples: Arc<transitions::Samples>,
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
            #[cfg(feature = "history")]
            history: None,
            watch_hubs: Arc::default(),
            caller_ring: TrustRing::Local,
            caller_read_only: false,
            adapter,
            fleet,
            policy: Arc::new(RwLock::new(policy)),
            #[cfg(feature = "media")]
            audio_tap_hub: Arc::new(AudioTapHub::new()),
            #[cfg(feature = "media")]
            display_capture_hub: Arc::new(DisplayCaptureHub::new()),
            #[cfg(feature = "media")]
            media_pipeline_hub: Arc::new(MediaPipelineHub::new()),
            wol_cache: Arc::new(WolCache::load_default()),
            observations: Default::default(),
            transition_samples: Default::default(),
            started_at: std::time::Instant::now(),
            started_at_ms,
        }
    }

    /// Bind authenticated context to this request, including nested and concurrent commands.
    pub fn for_caller(&self, ring: TrustRing, read_only: bool) -> Self {
        Self { caller_ring: ring, caller_read_only: read_only, ..self.clone() }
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

    /// Atomically replaces the active 4-ring [`CapabilityPolicy`] and bumps the codec policy epoch.
    pub fn set_policy(&self, policy: CapabilityPolicy) {
        let mut guard = self
            .policy
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = policy;
        self.transition_samples.invalidate();
        crate::codec::bump_policy_epoch();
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
    #[cfg(feature = "media")]
    pub fn audio_tap_hub(&self) -> &Arc<AudioTapHub> {
        &self.audio_tap_hub
    }

    /// Returns the demand-activated shared [`DisplayCaptureHub`] backing `watch screen.capture` / `watch display.capture`.
    #[cfg(feature = "media")]
    pub fn display_capture_hub(&self) -> &Arc<DisplayCaptureHub> {
        &self.display_capture_hub
    }

    /// Returns the demand-activated shared [`MediaPipelineHub`] backing composed audio/video pipelines.
    #[cfg(feature = "media")]
    pub fn media_pipeline_hub(&self) -> &Arc<MediaPipelineHub> {
        &self.media_pipeline_hub
    }

    /// Subscribes to (or starts on demand) a shared typed media pipeline matching `spec`.
    #[cfg(feature = "media")]
    pub fn subscribe_media_pipeline(
        &self,
        spec: PipelineSpec,
    ) -> Result<MediaPipelineSubscription, S2Error> {
        self.media_pipeline_hub
            .subscribe(&self.adapter, &self.audio_tap_hub, &spec)
    }

    /// Advertises audio/video media codecs and muxers available on this host adapter.
    #[cfg(feature = "media")]
    pub fn media_codecs(&self) -> Vec<String> {
        self.adapter.media_codecs()
    }

    /// Returns live counts of active demand-activated audio taps, display hubs, and media pipelines.
    #[cfg(feature = "media")]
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
        let entity = resources::codec_entity(entity);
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
        use linqr_codec::wire::{cbor, protobuf};
        let mut out=Vec::new();
        match format {
            WireFormat::Protobuf => {
                let schema=s2_codec().codec().schema(resources::codec_entity(entity)).ok_or_else(|| S2Error::UnknownDomain{requested:entity.into()})?;
                return protobuf::encode_protobuf_rows(schema,rows).map_err(codec_err_to_s2);
            }
            WireFormat::ProtoSchema => return self.proto_schema(entity).map(String::into_bytes),
            WireFormat::Cbor => return Ok(cbor::encode_cbor_value(&Value::Array(rows.to_vec()))),
            WireFormat::CborSeq => for row in rows {out.extend(cbor::encode_cbor_seq_item(row));},
            WireFormat::Json => return serde_json::to_vec(rows).map_err(|e|S2Error::Adapter(e.to_string())),
            WireFormat::Ndjson | WireFormat::Sse => for row in rows {
                if format==WireFormat::Sse {out.extend(b"data: ");}
                serde_json::to_writer(&mut out,row).map_err(|e| S2Error::Adapter(e.to_string()))?;
                out.push(b'\n');
                if format==WireFormat::Sse {out.push(b'\n');}
            },
            WireFormat::MultipartMixedReplace => return Err(S2Error::Adapter("Multipart requires a media stream".into())),
        }
        Ok(out)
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
                "lan/<host|all> suitable <inference|encoding|build> [vram=12GiB] [ram=16GiB] [cores=8] [disk=20GiB] [duration=2h]".into(),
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
                "GET /api/v1/s2?c=this | GET /api/v1/s2?c=describe%20<domain> | GET /api/v1/s2?c=<domain>%20where%20...".into(),
                "GET /api/v1/s2?c=lan/all%20suitable%20inference%20vram=12GiB%20ram=16GiB".into(),
                "POST /api/v1/s2 {\"c\":\"...\"} | POST /api/v1/s2 {\"version\":1,\"domain\":\"<domain>\",\"wire_query\":{...}}".into(),
                "GET /api/v1/s2?c=watch%20<domain> (SSE) | GET/PUT /api/v1/policy | POST /mcp".into(),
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
        self.permitted_domain(domain)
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
        self.execute_tokens(&tokenize_command_str(cmd)?)
    }

    /// Parses and executes pre-tokenized CLI arguments.
    pub fn execute_tokens(&self, tokens: &[String]) -> Result<S2Response, S2Error> {
        #[cfg(feature = "history")]
        if let [head, tail @ ..] = tokens
            && head.eq_ignore_ascii_case("history")
        {
            return self.execute_history_tokens(tail).map(|(response, _)| response);
        }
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
            #[cfg(feature = "fleet")]
            S2Command::FleetExec {
                target_host,
                inner_cmd,
            } => self.execute_fleet(&target_host, &inner_cmd),
            #[cfg(feature = "fleet")]
            S2Command::WorkloadRecommend { target_host, spec } => self
                .recommend_workload(&target_host, spec)
                .map(S2Response::WorkloadRecommendation),
            #[cfg(not(feature = "fleet"))]
            S2Command::FleetExec { .. } | S2Command::WorkloadRecommend { .. } => {
                Err(S2Error::Adapter("Fleet execution requires the fleet feature".into()))
            }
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
            } => self.normalized_run(&path, &args, dry_run),
            S2Command::Watch(spec) => Ok(S2Response::WatchRequired(spec)),
            S2Command::Query(dq) => self.execute_domain_query(dq),
            S2Command::Batch { mode, clauses } => self.execute_batch(mode, clauses),
        }
    }

    /// Bind the authenticated request context outside the client-supplied watch spec.
    /// The web adapter checks the stream target before dispatch. Transition sampling
    /// additionally reconciles each input for that caller on every tick.
    pub fn watch_for_caller(
        self: &Arc<Self>,
        spec: WatchSpec,
        ring: TrustRing,
        read_only: bool,
    ) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
        if ring == TrustRing::Off {
            return Box::pin(futures_util::stream::once(async {
                Err(S2Error::Query {domain:"watch".into(),message:"Caller access is off".into(),hint:"Check stream policy.".into()})
            }));
        }
        let scoped = Arc::new(self.for_caller(ring,read_only));
        stream_watch(scoped,spec)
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
    #[cfg(feature = "media")]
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
}

#[cfg(test)]
mod tests;
