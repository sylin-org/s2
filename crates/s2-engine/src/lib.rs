#![forbid(unsafe_code)]

pub mod adapter;
pub mod admission;
pub mod ask;
pub mod codec;
#[cfg(feature = "media")]
pub use s2_media::{HardwareAccel, MediaAdapter, display, dsp, fmp4, graph, pipeline};
pub mod battery;
mod context;
mod machine;
pub use machine::{MachineChange, MachineRevision};
pub mod diagnostics;
pub mod finite;
#[cfg(feature = "history")]
pub mod history;
pub mod intent;
pub mod linq_parser;
pub use s2_spec::{ActionMode, Disposition, SelectionActionReceipt, SelectionItemReceipt};
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ActionStep {
    pub verb: String,
    pub action_path: s2_spec::NamespacePath,
    pub args: Vec<String>,
}
pub mod mcp;
#[cfg(feature = "media")]
mod media_controls;
pub mod operator;
mod outcome;
mod response_wire;
pub use response_wire::encode_document;
pub mod registration;
pub mod schedule;
mod update;
pub use update::{SecurityReview, UpdatePlan, UpdateProof, UpdateStep};
#[cfg(all(feature = "media", test))]
mod pipeline_tests;
pub mod power_policy;
mod select_exec;
mod suggestions;
pub use context::ResourceRequest;
mod conditions;
mod evidence;
mod gaps;
mod readiness;
mod transitions;
pub mod watch;

mod doctor_exec;
#[cfg(feature = "fleet")]
mod fleet_exec;
pub mod permits;
mod workload_exec;

#[cfg(feature = "media")]
pub use adapter::{
    AudioEncoderSession, EncodedAudioChunk, EncodedVideoChunk, MediaFileOpenOptions,
    MediaFilePacket, MediaFileProbe, MediaFileReaderSession, VideoEncodeOptions,
    VideoEncoderSession,
};
pub use adapter::{
    ComputeAdapter, DesktopAdapter, DeviceAdapter, DomainAuditResult, FixtureAdapter,
    FixtureFleetProvider, FleetProvider, FleetRoster, HostAdapter, HostAuditBundle, HostFacts,
    MemberCall, MetaAdapter, NetworkAdapter, NoopFleetProvider, PackagesAdapter, PowerAdapter,
    RuntimeAdapter, S2Error, StorageAdapter, SystemAdapter, aggregate_doctor_report,
    assemble_host_rollup, assemble_machine_card, assemble_machine_card_with_policy,
    capture_host_snapshot, classify_s2_error_for_fleet, collect_host_audit,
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
pub use fleet_exec::{FleetSummary, parse_fleet_scope_prefix};
#[cfg(feature = "media")]
pub use fmp4::{
    AacTrackConfig, Fmp4Muxer, Fmp4Sample, H264Nal, H264TrackConfig, aac_lc_audio_specific_config,
    align_even_dims, annex_b_to_avcc, extract_sps_pps, f32_pcm_to_i16le_bytes,
    patch_wav_header_sizes, rgb24_to_nv12, split_annex_b_nals, wav_streaming_header,
};
#[cfg(feature = "media")]
pub use linq_parser::parse_pipeline_query_str;
pub use linq_parser::{
    BatchMode, DomainQuery, HavingClause, S2Command, is_file_image_token,
    namespace_collection_schema, parse_command_str, parse_console_watch_query_str,
    parse_display_watch_query_str, parse_domain_query_str, parse_duration,
    parse_namespace_watch_query_str, parse_spectrum_watch_query_str, parse_tokens,
    parse_watch_query_str, parse_workload_bool, parse_workload_max_age_secs, resolve_schema_column,
    schema_for_domain, tokenize_command_str, valid_fields_hint,
};
pub use operator::{
    PowerActionScheduler, UpdateJobHandle, UpdateJobManager, WolCache, default_wol_cache_path,
    send_wol_magic_packet,
};
#[cfg(feature = "media")]
pub use pipeline::{
    ActiveTapSummary, CanonicalPipelineSource, FILE_IMAGE_POLL_INTERVAL, MediaPipelineChunk,
    MediaPipelineHub, MediaPipelineSubscription, PipelineKey, PipelineSource, PipelineSpec,
    SignalKind, SignalSet, decode_ppm_p6_bytes, decode_ppm_p6_file, default_pipeline_audio_gain,
    default_pipeline_video_interval, normalize_file_path, open_wav_media_reader, probe_wav_file,
    stream_file_image_raw, validate_pipeline_slots,
};
pub use s2_spec::{
    PeerWorkloadEvidence, WorkloadCandidateEvaluation, WorkloadDecision, WorkloadProfile,
    WorkloadReasonCode, WorkloadRecommendationReport, WorkloadSpec, parse_capacity_mb,
};
pub use watch::{
    ConsoleWatchTarget, DisplayWatchTarget, NamespaceWatchTarget, SpectrumWatchTarget, WatchSpec,
    default_console_watch_interval, default_display_watch_interval, default_spectrum_interval,
    default_system_events_interval, default_watch_interval, stream_namespace_events,
    stream_system_events, stream_watch, watch_console_stream,
};
#[cfg(feature = "media")]
pub use watch::{stream_audio_spectrum, stream_display_capture, stream_display_raw};

use futures_core::Stream;
use linqr::entity::{Queryable, Schema};
use linqr_wire::{WireLimits, WireQuery};
use s2_spec::{
    AdapterInfo, AudioDirection, CapabilityPolicy, CardMode, DisplayCaptureOptions, DoctorReport,
    DomainDescriptor, ExplainReport, FleetAggregation, FleetFailureKind, FleetOrderScope,
    FleetPeerOutcome, HostDiff, HostRollup, HostSnapshot, KoiSpaceSummary, MachineCard,
    MutationReceipt, NamespaceDescriptor, NamespaceKind, NamespacePath, NamespaceReadReport,
    NamespaceReceipt, NamespaceValue, PolicyVerb, ResourcePath, S2StreamEvent, SetupCategory,
    SetupReport, SubstrateOverview, TrustRing, describe_overview,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};

/// Generous default limits so unfiltered collection queries (`s2 service.inventory`, `s2 process.inventory`)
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
    /// Only this execution can attest that it performed a local read.
    /// A forwarded or reloaded document conveys no such authority.
    #[serde(skip)]
    pub local_read: bool,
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
    Ask(#[serde(deserialize_with = "response_wire::payload")] AskResponse),
    HostRollup(#[serde(deserialize_with = "response_wire::payload")] HostRollup),
    Card(MachineCard),
    Doctor(DoctorReport),
    Setup(SetupReport),
    Explain(ExplainReport),
    Snapshot {
        #[serde(deserialize_with = "response_wire::payload")]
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
    WorkloadRecommendation(
        #[serde(deserialize_with = "response_wire::payload")] WorkloadRecommendationReport,
    ),
    QueryResult {
        domain: String,
        archetype: String,
        count: usize,
        total_unfiltered: usize,
        rows: Vec<Value>,
        details: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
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
    Mutation(#[serde(serialize_with = "outcome::service_wire")] MutationReceipt),
    NamespaceRead(NamespaceReadReport),
    SelectionActionReceipt(SelectionActionReceipt),
    NamespaceReceipt(#[serde(serialize_with = "outcome::namespace_wire")] NamespaceReceipt),
    Batch {
        mode: BatchMode,
        results: Vec<S2Response>,
    },
    /// A runtime failure in an admitted batch. Earlier receipts remain available.
    ClauseFailure {
        index: usize,
        error: Box<S2Error>,
    },
    WatchRequired(WatchSpec),
}

type SubstrateReader = fn(&str) -> Result<s2_spec::NamespaceReadReport, S2Error>;

/// Ingest-agnostic S² execution engine shared by CLI and Web/HTTP/SSE adapters.
#[derive(Clone)]
pub struct S2Engine {
    #[cfg(feature = "history")]
    history: Option<Arc<history::History>>,
    watch_hubs: Arc<watch::WatchHubs>,
    caller_ring: TrustRing,
    caller_read_only: bool,
    adapter: Arc<dyn SystemAdapter>,
    fleet: Arc<dyn FleetProvider>,
    policy: Arc<RwLock<CapabilityPolicy>>,
    policy_revision: tokio::sync::watch::Sender<()>,
    machine: Arc<machine::MachineModel>,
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
    substrate_reader: Option<SubstrateReader>,
}

impl S2Engine {
    pub fn new(adapter: Arc<dyn SystemAdapter>) -> Self {
        Self::with_fleet(adapter, Arc::new(NoopFleetProvider))
    }

    pub fn with_fleet(adapter: Arc<dyn SystemAdapter>, fleet: Arc<dyn FleetProvider>) -> Self {
        Self::with_fleet_and_policy(adapter, fleet, CapabilityPolicy::default())
    }

    pub fn with_fleet_and_policy(
        adapter: Arc<dyn SystemAdapter>,
        fleet: Arc<dyn FleetProvider>,
        policy: CapabilityPolicy,
    ) -> Self {
        Self::from_parts(adapter, fleet, policy, WolCache::load_default())
    }

    /// Use default policy and a private, empty Wake-on-LAN cache without disk access.
    pub fn isolated(adapter: Arc<dyn SystemAdapter>) -> Self {
        Self::isolated_with_fleet(adapter, Arc::new(NoopFleetProvider))
    }

    /// Like [`Self::isolated`], with an explicit fleet provider.
    pub fn isolated_with_fleet(
        adapter: Arc<dyn SystemAdapter>,
        fleet: Arc<dyn FleetProvider>,
    ) -> Self {
        Self::from_parts(
            adapter,
            fleet,
            CapabilityPolicy::default(),
            WolCache::in_memory(),
        )
    }

    fn from_parts(
        adapter: Arc<dyn SystemAdapter>,
        fleet: Arc<dyn FleetProvider>,
        policy: CapabilityPolicy,
        wol_cache: WolCache,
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
            policy_revision: tokio::sync::watch::channel(()).0,
            machine: Arc::default(),
            #[cfg(feature = "media")]
            audio_tap_hub: Arc::new(AudioTapHub::new()),
            #[cfg(feature = "media")]
            display_capture_hub: Arc::new(DisplayCaptureHub::new()),
            #[cfg(feature = "media")]
            media_pipeline_hub: Arc::new(MediaPipelineHub::new()),
            wol_cache: Arc::new(wol_cache),
            observations: Default::default(),
            transition_samples: Default::default(),
            started_at: std::time::Instant::now(),
            started_at_ms,
            substrate_reader: None,
        }
    }

    /// Read managed runtime identity at the authorized clause, before dependent actions.
    pub fn with_substrate_reader(&self, reader: SubstrateReader) -> Self {
        Self {
            substrate_reader: Some(reader),
            ..self.clone()
        }
    }

    /// Bind authenticated context to this request, including nested and concurrent commands.
    pub fn for_caller(&self, ring: TrustRing, read_only: bool) -> Self {
        Self {
            caller_ring: ring,
            caller_read_only: read_only,
            ..self.clone()
        }
    }

    /// Returns the Wake-on-LAN cache shared by clones of this engine.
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

    #[cfg(feature = "media")]
    pub fn media_adapter(&self) -> Arc<dyn MediaAdapter> {
        self.adapter.clone()
    }

    pub fn adapter(&self) -> &Arc<dyn SystemAdapter> {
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

    pub fn set_policy(&self, policy: CapabilityPolicy) {
        self.commit_policy(None, policy, |_| Ok(()))
            .expect("in-memory unconditional replacement");
    }

    /// Subscribe before reading a policy or opening any of its sources.
    pub fn policy_revision(&self) -> tokio::sync::watch::Receiver<()> {
        self.policy_revision.subscribe()
    }

    /// Persist only a current edit and publish only a durable change.
    /// The persistence callback must not call back into this engine.
    pub fn commit_policy(
        &self,
        expected: Option<&tokio::sync::watch::Receiver<()>>,
        policy: CapabilityPolicy,
        persist: impl FnOnce(&CapabilityPolicy) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut guard = self
            .policy
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if expected.is_some_and(|revision| revision.has_changed().unwrap_or(true)) {
            return Err("Policy changed during edit. Reload and retry.".into());
        }
        persist(&policy)?;
        self.policy_revision.send_replace(());
        *guard = policy;
        drop(guard);
        self.invalidate_machine(MachineChange::Policy);
        self.transition_samples.invalidate();
        crate::codec::bump_policy_epoch();
        Ok(())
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

    /// Returns the demand-activated shared [`AudioTapHub`] backing `watch audio.playback.spectrum`.
    #[cfg(feature = "media")]
    pub fn audio_tap_hub(&self) -> &Arc<AudioTapHub> {
        &self.audio_tap_hub
    }

    /// Returns the demand-activated shared [`DisplayCaptureHub`] backing `watch display.capture` / `watch display.capture`.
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
        self.subscribe_media_graph(&spec.to_graph()?)
    }

    /// Authorize all data and control inputs before opening or sharing a worker.
    #[cfg(feature = "media")]
    pub fn subscribe_media_graph(
        &self,
        graph: &s2_media::graph::MediaGraph,
    ) -> Result<MediaPipelineSubscription, S2Error> {
        let revision = self.policy_revision();
        graph.validate()?;
        for target in graph.policy_targets() {
            self.authorize_media_target(&target)?;
        }
        let reader = self.media_controls(graph)?;
        self.media_pipeline_hub
            .subscribe_observed(&self.media_adapter(), &self.audio_tap_hub, graph, reader)
            .map(|s| s.bind_revision(revision))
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
        // A protobuf schema has fixed field numbers. Never emit a full schema
        // when this caller can discover only a subset of its fields.
        let unknown = || S2Error::UnknownDomain {
            requested: entity.to_owned(),
        };
        let resource = s2_spec::ResourcePath::resolve(entity).ok_or_else(unknown)?;
        let entity = resource.name();
        let tool = self.describe_tool_for_entity(entity).ok_or_else(unknown)?;
        let fields = &tool["inputSchema"]["x-linqr-entity"]["properties"];
        let schema = self
            .codec_descriptor()
            .entities
            .into_iter()
            .find(|e| e.name == entity)
            .ok_or_else(unknown)?;
        if schema.columns.iter().any(|c| fields.get(&c.name).is_none()) {
            return Err(unknown());
        }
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
        match format {
            WireFormat::Protobuf => {
                let schema = s2_codec()
                    .codec()
                    .schema(context::codec_entity(entity))
                    .ok_or_else(|| S2Error::UnknownDomain {
                        requested: entity.into(),
                    })?;
                linqr_codec::wire::protobuf::encode_protobuf_rows(schema, rows)
                    .map_err(codec_err_to_s2)
            }
            WireFormat::ProtoSchema => self.proto_schema(entity).map(String::into_bytes),
            WireFormat::MultipartMixedReplace => {
                Err(S2Error::Adapter("Multipart requires a media stream".into()))
            }
            _ => {
                let mut bytes = Vec::new();
                format
                    .write_rows(rows, &mut bytes)
                    .map_err(|e| S2Error::Adapter(e.to_string()))?;
                Ok(bytes)
            }
        }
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
            summary: "Check this machine, investigate problems and manage your fleet.".into(),
            grammar: "s2 [this|fleet/<host>] <domain> [key] [where <expr>] [orderby <f> [asc|desc]] [skip <n>] [take <n>] [select <f1,f2>] [count|exists]".into(),
            domains:s2_spec::Catalog::nodes().map(|n|n.path.to_owned()).collect(),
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
                "get <ns> [linq_clauses... | mime] | [plan] set <ns> <val...> | <subject> plan|do <verb> [args...]".into(),
                "service/<id> plan|do start|stop|restart|enable|disable".into(),
                "explain <service-or-route>".into(),
                "watch <domain> [key] [where ...] [take <n>] [within <dur>] [every <dur>] [changes_only|no_initial]".into(),
                "snapshot [path] | diff <path>".into(),
                "fleet/<host|all> <cmd>".into(),
                "fleet/<host|all> suitable <inference|encoding|build> [vram=12GiB] [ram=16GiB] [cores=8] [disk=20GiB] [duration=2h]".into(),
            ],
            combinators: vec![
                "then (sequential / mutate-then-watch)".into(),
                "also (concurrent scatter-gather)".into(),
            ],
            examples: vec![
                "s2 this".into(),
                "s2 describe system.device.inventory".into(),
                "s2 ask \"gpu vram\"".into(),
                "s2 system.compute.memory.inventory having pools where medium=vram and available_mb ge 4096".into(),
                "s2 system.service.inventory where status=up select id,category,description take 10".into(),
                "s2 fleet/all suitable inference vram=12GiB ram=16GiB".into(),
            ],
            web_api: vec![
                "GET /api/v1/s2?c=this | GET /api/v1/s2?c=describe%20<domain> | GET /api/v1/s2?c=<domain>%20where%20...".into(),
                "GET /api/v1/s2?c=fleet/all%20suitable%20inference%20vram=12GiB%20ram=16GiB".into(),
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
    pub fn describe_domain(&self, domain: ResourcePath) -> DomainDescriptor {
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
        self.execute_tokens(&linq_parser::command_tokens(cmd, true)?)
    }

    /// Parses and executes pre-tokenized CLI arguments.
    pub fn execute_tokens(&self, tokens: &[String]) -> Result<S2Response, S2Error> {
        #[cfg(feature = "history")]
        if let [head, tail @ ..] = tokens
            && head.eq_ignore_ascii_case("history")
        {
            return self
                .execute_history_tokens(tail)
                .map(|(response, _)| response);
        }
        let parsed = parse_tokens(tokens)?;
        self.execute_command(parsed)
    }

    /// Executes a pre-parsed [`S2Command`].
    pub fn execute_command(&self, cmd: S2Command) -> Result<S2Response, S2Error> {
        cmd.plan()?
            .authorize(self, self.caller_ring, self.caller_read_only)?;
        self.dispatch_command(cmd)
    }

    fn dispatch_command(&self, cmd: S2Command) -> Result<S2Response, S2Error> {
        match cmd {
            S2Command::Help => Ok(S2Response::Help(self.help())),
            S2Command::DescribeOverview => {
                Ok(S2Response::DescribeOverview(self.describe_overview()))
            }
            S2Command::DescribeDomain(d) => Ok(S2Response::DescribeDomain(self.describe_domain(d))),
            S2Command::DescribeNamespace(path) => Ok(S2Response::DescribeNamespace(
                self.describe_namespace(&path)?,
            )),
            S2Command::Ask(q) => Ok(S2Response::Ask(self.ask(&q))),
            S2Command::HostRollup => {
                self.execute_wire_query(ResourcePath::HOST, WireQuery::default(), None)
            }
            S2Command::Card => {
                self.execute_wire_query(ResourcePath::HOST_CARD, WireQuery::default(), None)
            }
            S2Command::Doctor => {
                self.execute_wire_query(ResourcePath::HOST_AUDIT, WireQuery::default(), None)
            }
            S2Command::Setup { category } => Ok(S2Response::Setup(self.setup_check(category)?)),
            S2Command::Explain(target) => self.execute_explain(&target),
            S2Command::Snapshot { path } => self.execute_snapshot(path),
            S2Command::Diff { path } => self.execute_diff(&path),
            #[cfg(feature = "fleet")]
            S2Command::FleetExec {
                target_host,
                inner_cmd,
                ..
            } => self.execute_fleet(&target_host, &inner_cmd),
            #[cfg(feature = "fleet")]
            S2Command::WorkloadRecommend { target_host, spec } => self
                .recommend_workload(&target_host, spec)
                .map(S2Response::WorkloadRecommendation),
            #[cfg(not(feature = "fleet"))]
            S2Command::FleetExec { .. } | S2Command::WorkloadRecommend { .. } => Err(
                S2Error::Adapter("Fleet execution requires the fleet feature".into()),
            ),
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
            } => self.execute(ResourceRequest::Write {
                path: &path,
                args: &args,
                blob: None,
                dry: dry_run,
            }),
            S2Command::ActionInvoke {
                subject,
                mode,
                mut steps,
                ..
            } => {
                if steps.len() == 1 {
                    let step = steps.pop().expect("one checked step");
                    self.execute(ResourceRequest::Run {
                        path: &step.action_path,
                        args: &step.args,
                        dry: mode == ActionMode::Plan,
                    })
                } else {
                    let clauses = steps
                        .into_iter()
                        .map(|step| S2Command::ActionInvoke {
                            subject: subject.clone(),
                            mode,
                            steps: vec![step],
                            output_format: None,
                        })
                        .collect();
                    self.execute_batch(BatchMode::Sequential, clauses)
                }
            }
            S2Command::SelectAction {
                source,
                wire_query,
                mode,
                steps,
                ..
            } => self
                .execute_selection(source, &wire_query, mode, &steps)
                .map(S2Response::SelectionActionReceipt),
            S2Command::Watch(spec) => self.execute(ResourceRequest::Watch(Box::new(spec))),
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
                Err(S2Error::Query {
                    domain: "watch".into(),
                    message: "Caller access is off".into(),
                    hint: "Check stream policy.".into(),
                })
            }));
        }
        let scoped = Arc::new(self.for_caller(ring, read_only));
        stream_watch(scoped, spec)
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

                for (index, clause) in clauses.into_iter().enumerate() {
                    if let S2Command::Watch(mut spec) = clause {
                        if let Some(ref receipt) = last_mutation {
                            // A preview has no change to observe. Failed receipts already stop the sequence.
                            if receipt.dry_run {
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

                    let resp = match self.dispatch_command(clause) {
                        Ok(response) => response,
                        Err(error) => {
                            results.push(S2Response::ClauseFailure {
                                index,
                                error: Box::new(error),
                            });
                            break;
                        }
                    };
                    if resp.action_failed() {
                        results.push(resp);
                        break;
                    }
                    last_mutation = match &resp {
                        S2Response::Mutation(r) => Some(r.clone()),
                        _ => None,
                    };
                    results.push(resp);
                }

                Ok(S2Response::Batch { mode, results })
            }
            BatchMode::Concurrent => {
                let results = schedule::indexed_map(
                    clauses,
                    admission::MAX_WORKERS,
                    || false,
                    |item| self.dispatch_command(item),
                )
                .into_iter()
                .enumerate()
                .map(|(index, result)| {
                    result
                        .unwrap_or_else(|e| Err(S2Error::Adapter(e.into())))
                        .unwrap_or_else(|error| S2Response::ClauseFailure {
                            index,
                            error: Box::new(error),
                        })
                })
                .collect();
                Ok(S2Response::Batch { mode, results })
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "../../isolated_test.rs"]
mod isolated_test;

#[cfg(test)]
#[path = "../../test_support.rs"]
mod test_support;

#[cfg(test)]
use s2_spec::{NamespaceAccess, NamespaceSensitivity};
