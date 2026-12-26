use crate::domains::{
    AdapterInfo, Archetype, DeviceExport, DeviceRecord, MachineCard, MemoryPool, MetricSample,
    ProcessRecord, ServiceDependency, ServiceRecord, SocketBinding, StorageVolume,
};
use crate::namespace::NamespaceCapabilityRow;
use linqr::entity::{ColType, ColumnDef, Queryable};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDescriptor {
    pub name: String,
    pub ty: String,
    pub nullable: bool,
    pub is_key: bool,
    pub synthetic: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub variants: Vec<String>,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubCollectionDescriptor {
    pub name: String,
    pub usage: String,
    pub description: String,
    pub fields: Vec<FieldDescriptor>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerbDescriptor {
    pub verb: String,
    pub supports_dry_run: bool,
    pub convergence_watch: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExampleDescriptor {
    pub intent: String,
    pub cli: String,
    pub web: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DomainDescriptor {
    pub domain: String,
    pub aliases: Vec<String>,
    pub archetype: String,
    pub summary: String,
    pub adapter: String,
    pub elevation_state: String,
    pub active_capabilities: Vec<String>,
    pub supports_point_lookup: bool,
    pub supports_watch: bool,
    pub fields: Vec<FieldDescriptor>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub sub_collections: Vec<SubCollectionDescriptor>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub verbs: Vec<VerbDescriptor>,
    pub examples: Vec<ExampleDescriptor>,
    pub json_schema: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainOverviewItem {
    pub domain: String,
    pub aliases: Vec<String>,
    pub archetype: String,
    pub queryable_fields: usize,
    pub supports_watch: bool,
    pub verbs: Vec<String>,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstrateOverview {
    pub target: String,
    pub adapter: String,
    pub os_family: String,
    pub caller_user: String,
    pub elevation: String,
    pub capabilities: Vec<String>,
    pub grammar_hint: String,
    pub domains: Vec<DomainOverviewItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CanonicalDomain {
    This,
    Card,
    Lan,
    Doctor,
    Capabilities,
    Memory,
    Storage,
    Devices,
    Services,
    Processes,
    Sockets,
    Metrics,
}

impl CanonicalDomain {
    pub const ALL: &'static [Self] = &[
        Self::This,
        Self::Card,
        Self::Lan,
        Self::Doctor,
        Self::Capabilities,
        Self::Memory,
        Self::Storage,
        Self::Devices,
        Self::Services,
        Self::Processes,
        Self::Sockets,
        Self::Metrics,
    ];

    pub fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "this" | "host" | "system" | "sysinfo" => Some(Self::This),
            "card" | "spec" => Some(Self::Card),
            "lan" | "cards" | "fleet" | "peers" | "nodes" => Some(Self::Lan),
            "doctor" | "anomalies" | "health" | "audit" | "wtf" => Some(Self::Doctor),
            "capabilities" | "capability" | "caps" | "ns" => Some(Self::Capabilities),
            "memory" | "mem" | "ram" | "vram" | "pools" | "memory_pools" => Some(Self::Memory),
            "storage" | "disk" | "disks" | "volume" | "volumes" | "fs" => Some(Self::Storage),
            "devices" | "device" | "dev" | "hardware" | "hw" | "pci" | "usb" | "gpu" | "gpus" => {
                Some(Self::Devices)
            }
            "services" | "service" | "svc" | "daemon" | "daemons" | "scm" => Some(Self::Services),
            "processes" | "process" | "proc" | "procs" | "ps" | "tasks" => Some(Self::Processes),
            "sockets" | "socket" | "ports" | "port" | "listeners" => Some(Self::Sockets),
            "metrics" | "metric" | "signals" | "telemetry" | "cpu" | "load" => Some(Self::Metrics),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::This => "this",
            Self::Card => "card",
            Self::Lan => "lan",
            Self::Doctor => "doctor",
            Self::Capabilities => "capabilities",
            Self::Memory => "memory",
            Self::Storage => "storage",
            Self::Devices => "devices",
            Self::Services => "services",
            Self::Processes => "processes",
            Self::Sockets => "sockets",
            Self::Metrics => "metrics",
        }
    }

    pub fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::This => &["host", "sysinfo"],
            Self::Card => &["spec"],
            Self::Lan => &["cards", "fleet", "peers", "nodes"],
            Self::Doctor => &["health", "anomalies", "audit"],
            Self::Capabilities => &["capability", "caps", "ns"],
            Self::Memory => &["mem", "ram", "vram", "pools"],
            Self::Storage => &["volume", "volumes", "disk", "disks"],
            Self::Devices => &["device", "hardware", "hw", "gpu"],
            Self::Services => &["service", "svc", "scm"],
            Self::Processes => &["process", "proc", "ps"],
            Self::Sockets => &["socket", "port", "ports", "listeners"],
            Self::Metrics => &["metric", "signals", "cpu"],
        }
    }
}

fn format_col_type(col: &ColumnDef) -> String {
    let base = match col.ty {
        ColType::I64 => "i64",
        ColType::U64 => "u64",
        ColType::F64 => "f64",
        ColType::Bool => "bool",
        ColType::Text => "str",
        ColType::Sym => "enum",
        ColType::Bytes => "bytes",
        ColType::Date => "date",
        ColType::Timestamp => "timestamp",
        ColType::Uuid => "uuid",
        ColType::Decimal => "decimal",
        _ => "scalar",
    };
    if col.nullable {
        format!("{base}?")
    } else {
        base.to_owned()
    }
}

fn build_fields<T: Queryable>(
    meta_fn: impl Fn(&str) -> (bool, &'static str),
) -> Vec<FieldDescriptor> {
    T::schema()
        .columns
        .iter()
        .map(|col| {
            let name = col.path.join(".");
            let (synthetic, desc) = meta_fn(&name);
            let variants = col
                .variants
                .unwrap_or(&[])
                .iter()
                .map(|v| (*v).to_owned())
                .collect();
            FieldDescriptor {
                is_key: T::schema().key.iter().any(|&k| std::ptr::eq(T::schema().col(k), col)),
                ty: format_col_type(col),
                nullable: col.nullable,
                synthetic,
                variants,
                description: desc.to_owned(),
                name,
            }
        })
        .collect()
}

fn machine_card_fields() -> Vec<FieldDescriptor> {
    build_fields::<MachineCard>(|name| match name {
        "id" => (false, "Host identifier / hostname (O(1) key)"),
        "address" => (false, "Peer IPv4 address ('127.0.0.1' locally)"),
        "port" => (false, "HTTP API port (0 locally when not serving, e.g. 7722 for peers)"),
        "os" => (false, "Normalized OS family ('windows' | 'linux')"),
        "distro" => (false, "Compact OS / distribution label (e.g. 'Windows 11 Pro', 'CachyOS')"),
        "arch" => (false, "CPU architecture ('x86_64', 'i686', 'aarch64')"),
        "init" => (false, "Service manager ('scm', 'systemd', 'openrc', 'runit', 'rc.d', 'unknown')"),
        "mode" => (false, "Access posture ('local' | 'ro' | 'rw')"),
        "cpu_brand" => (false, "CPU model string"),
        "cpu_cores" => (false, "Physical CPU core count"),
        "cpu_threads" => (false, "Logical CPU thread count"),
        "dram_mb" => (false, "Total physical DRAM in MiB"),
        "gpu" => (false, "Primary GPU adapter name or 'none'"),
        "vram_mb" => (false, "Total dedicated GPU VRAM in MiB (0 when integrated/headless)"),
        "storage_gb" => (false, "Total mounted storage capacity in GiB"),
        "storage_buses" => (false, "Sorted unique storage bus tags (e.g. 'nvme,sata,usb')"),
        "caps" => (false, "Array of active S² capability tags"),
        "health" => (true, "High-level health verdict ('ok' | 'attention' | 'indeterminate')"),
        "anomalies" => (true, "Active doctor anomaly count"),
        "coverage" => (true, "Observation coverage state ('available' | 'partial' | 'stale' | 'unavailable')"),
        "trust" => (true, "Cryptographic or local trust provenance ('verified' | 'ambient' | 'local')"),
        "https_url" => (true, "Optional MeshHttps URL when mapped via a local Koi proxy route"),
        _ => (false, "MachineCard attribute"),
    })
}

pub fn describe_overview(adapter: &AdapterInfo) -> SubstrateOverview {
    let domains = CanonicalDomain::ALL
        .iter()
        .copied()
        .map(|d| {
            let desc = describe_domain(d, adapter);
            DomainOverviewItem {
                domain: desc.domain,
                aliases: desc.aliases,
                archetype: desc.archetype,
                queryable_fields: desc.fields.len(),
                supports_watch: desc.supports_watch,
                verbs: desc.verbs.into_iter().map(|v| v.verb).collect(),
                summary: desc.summary,
            }
        })
        .collect();
    SubstrateOverview {
        target: "this".into(),
        adapter: adapter.adapter_id.clone(),
        os_family: adapter.os_family.clone(),
        caller_user: adapter.caller_user.clone(),
        elevation: format!("{:?}", adapter.elevation),
        capabilities: adapter.capabilities.clone(),
        grammar_hint: "s2 [this|lan/<host>] <domain> [key] [having <subcol>] [where <field> <op> <val> [and|or ...]] [orderby <field> [asc|desc]] [take <n>] [select <f1,f2>]".into(),
        domains,
    }
}

pub fn describe_domain(domain: CanonicalDomain, adapter: &AdapterInfo) -> DomainDescriptor {
    let elev = format!("{:?}", adapter.elevation);
    match domain {
        CanonicalDomain::This => DomainDescriptor {
            domain: "this".into(),
            aliases: domain.aliases().iter().map(|s| (*s).into()).collect(),
            archetype: "Host Triage Rollup".into(),
            summary: "Single-turn host orientation rollup: OS build, CPU topology, physical DRAM, DXGI GPU dedicated VRAM, storage capacity, service counts, socket exposure, caller privileges, and active synthetic anomalies.".into(),
            adapter: adapter.adapter_id.clone(),
            elevation_state: elev,
            active_capabilities: adapter.capabilities.clone(),
            supports_point_lookup: false,
            supports_watch: false,
            fields: Vec::new(),
            sub_collections: Vec::new(),
            verbs: Vec::new(),
            examples: vec![
                ExampleDescriptor {
                    intent: "Instant 1-turn host orientation & anomaly summary".into(),
                    cli: "s2 this".into(),
                    web: "GET /api/this".into(),
                },
                ExampleDescriptor {
                    intent: "Scatter-gather memory, storage, and live metrics in one turn".into(),
                    cli: "s2 memory also storage also metrics".into(),
                    web: "POST /api/exec {\"cmd\":\"memory also storage also metrics\"}".into(),
                },
            ],
            json_schema: serde_json::json!({"type": "object", "title": "ThisRollup"}),
        },
        CanonicalDomain::Card => {
            let fields = machine_card_fields();
            DomainDescriptor {
                domain: "card".into(),
                aliases: domain.aliases().iter().map(|s| (*s).into()).collect(),
                archetype: "Machine Identity Card".into(),
                summary: "Compact, single-UDP mDNS-TXT-compatible hardware, OS, capability, and anomaly health identity card for the local host.".into(),
                adapter: adapter.adapter_id.clone(),
                elevation_state: elev,
                active_capabilities: adapter.capabilities.clone(),
                supports_point_lookup: false,
                supports_watch: false,
                fields,
                sub_collections: Vec::new(),
                verbs: Vec::new(),
                examples: vec![ExampleDescriptor {
                    intent: "Inspect this host's compact MachineCard (OS, CPU, DRAM, GPU/VRAM, storage buses, capabilities, health)".into(),
                    cli: "s2 card".into(),
                    web: "GET /api/this/card".into(),
                }],
                json_schema: linqr_wire::Questions::schema(&linqr::prelude::Permit::<MachineCard>::unrestricted()),
            }
        }
        CanonicalDomain::Lan => {
            let fields = machine_card_fields();
            DomainDescriptor {
                domain: "lan".into(),
                aliases: domain.aliases().iter().map(|s| (*s).into()).collect(),
                archetype: Archetype::topology_and_bindings.as_str().into(),
                summary: "Gear-1 zero-TCP mDNS LAN peer MachineCard catalog queryable via Shell-Native LINQ, plus Gear-2 `lan/<host|all> <cmd>` remote fan-out with capability pruning.".into(),
                adapter: adapter.adapter_id.clone(),
                elevation_state: elev,
                active_capabilities: adapter.capabilities.clone(),
                supports_point_lookup: true,
                supports_watch: true,
                fields,
                sub_collections: Vec::new(),
                verbs: Vec::new(),
                examples: vec![
                    ExampleDescriptor {
                        intent: "List all discovered LAN peer MachineCards zero-TCP via mDNS".into(),
                        cli: "s2 lan cards".into(),
                        web: "GET /api/lan".into(),
                    },
                    ExampleDescriptor {
                        intent: "List cryptographically verified LAN machines enrolled in Koi Certmesh".into(),
                        cli: "s2 lan cards where trust=verified".into(),
                        web: "GET /api/lan?q=where%20trust=verified".into(),
                    },
                    ExampleDescriptor {
                        intent: "Count LAN machines with less than 8 GiB RAM".into(),
                        cli: "s2 lan cards where dram_mb lt 8192 count".into(),
                        web: "GET /api/lan?q=where%20dram_mb%20lt%208192%20count".into(),
                    },
                    ExampleDescriptor {
                        intent: "Fan out a doctor audit across all discovered LAN peers".into(),
                        cli: "s2 lan/all doctor".into(),
                        web: "POST /api/exec {\"cmd\":\"lan/all doctor\"}".into(),
                    },
                    ExampleDescriptor {
                        intent: "Query dedicated GPU VRAM across capable LAN peers (auto-skips hosts with vram_mb=0)".into(),
                        cli: "s2 lan/all memory where medium=vram".into(),
                        web: "POST /api/exec {\"cmd\":\"lan/all memory where medium=vram\"}".into(),
                    },
                    ExampleDescriptor {
                        intent: "Stream live LAN peer arrival, health changes, and departure events".into(),
                        cli: "s2 watch lan cards take 5 within 10s".into(),
                        web: "GET /api/watch/lan?take=5&within=10s".into(),
                    },
                ],
                json_schema: linqr_wire::Questions::schema(&linqr::prelude::Permit::<MachineCard>::unrestricted()),
            }
        }
        CanonicalDomain::Doctor => DomainDescriptor {
            domain: "doctor".into(),
            aliases: domain.aliases().iter().map(|s| (*s).into()).collect(),
            archetype: "LinqR Policy & Anomaly Audit".into(),
            summary: "Evaluates compiled LinqR #[rules] policies across memory pools, storage volumes, device bindings/links, wildcard sensitive sockets, and crashed autostart services.".into(),
            adapter: adapter.adapter_id.clone(),
            elevation_state: elev,
            active_capabilities: adapter.capabilities.clone(),
            supports_point_lookup: false,
            supports_watch: false,
            fields: Vec::new(),
            sub_collections: Vec::new(),
            verbs: Vec::new(),
            examples: vec![ExampleDescriptor {
                intent: "Run cross-domain synthetic anomaly & bottleneck audit".into(),
                cli: "s2 doctor".into(),
                web: "GET /api/this/doctor".into(),
            }],
            json_schema: serde_json::json!({"type": "object", "title": "DoctorReport"}),
        },
        CanonicalDomain::Capabilities => {
            let fields = build_fields::<NamespaceCapabilityRow>(|name| match name {
                "namespace" => (false, "Canonical dot-separated `system.*` namespace path (O(1) key)"),
                "monikers" => (false, "Comma-joined authorized short monikers (e.g. `audio`, `clock,time`, `clipboard,clip`)"),
                "kind" => (false, "Node kind (`subtree` | `property` | `collection` | `action` | `stream`)"),
                "access" => (false, "Access mode (`ro` | `rw` | `exec`)"),
                "sensitivity" => (false, "Security sensitivity tier (`public` | `control` | `privileged` | `secret`)"),
                "exposure" => (false, "Effective 4-ring policy exposure summary (e.g. `r:mesh w:local`, `stream:mesh`)"),
                "status" => (true, "Reconciled availability (`available` | `permission_denied` | `session_unavailable` | `hardware_absent` | `unsupported`)"),
                "implemented" => (true, "True when the host OS adapter implements this capability"),
                "has_gap" => (false, "An identified boundary or evidence gap. False does not certify an untested provider."),
                "gap" => (true, "Stable explanation code for this caller and observation."),
                "explanation" => (true, "What the available evidence establishes and what remains unknown."),
                "remediation" => (true, "Optional operator guidance. Never executable input."),
                "suggestion_ids" => (true, "Matching optional feature IDs on this host, comma separated. Check package.suggestion.inventory before acting."),
                "basis" => (true, "Evidence for this signal. Declared means registration only."),
                "confidence" => (true, "Confidence in this observation, independent of caller access."),
                "evidence_source" => (true, "Origin of evidence, without raw device identifiers."),
                "observed_at_ms" => (true, "When the evidence was collected in Unix milliseconds."),
                "last_known" => (true, "Prior evidence state, never asserted as current."),
                "last_known_at_ms" => (true, "Timestamp of prior evidence in Unix milliseconds."),
                "last_known_source" => (true, "Source of the previous observation."),
                "hardware_present" => (true, "Current hardware presence where explicitly established, otherwise null."),
                "session_available" => (true, "True when a compatible user/desktop/audio session is active"),
                "caller_permitted" => (true, "True when current capability policy permits this caller to access the namespace"),
                "setup_item_id" => (true, "Optional linked `s2 setup --check` item ID that can satisfy missing prerequisites (never auto-applied)"),
                "unavailable_reason" => (true, "Concise reason when `status != available`"),
                "value_type" => (false, "Human-readable value or parameter type signature"),
                "backend" => (false, "Resolved OS backend handle backing this capability"),
                "summary" => (false, "Concise semantic description of the capability"),
                "elevation_required" => (false, "True when mutating or invoking this capability requires elevated privileges"),
                "example" => (false, "Canonical CLI usage example"),
                _ => (false, "Capability namespace attribute"),
            });
            DomainDescriptor {
                domain: "capabilities".into(),
                aliases: domain.aliases().iter().map(|s| (*s).into()).collect(),
                archetype: "Capability Namespace Catalog".into(),
                summary: "Cold, queryable catalog of active Tier-0 `system.*` host capability namespaces, authorized monikers, types, sensitivity tiers, and OS backends.".into(),
                adapter: adapter.adapter_id.clone(),
                elevation_state: elev,
                active_capabilities: adapter.capabilities.clone(),
                supports_point_lookup: true,
                supports_watch: false,
                fields,
                sub_collections: Vec::new(),
                verbs: vec![
                    VerbDescriptor {
                        verb: "get".into(),
                        supports_dry_run: false,
                        convergence_watch: String::new(),
                        description: "Read a capability namespace subtree, property, collection, or slash-keyed item.".into(),
                    },
                    VerbDescriptor {
                        verb: "set".into(),
                        supports_dry_run: true,
                        convergence_watch: String::new(),
                        description: "Mutate a writable (`access=rw`) capability property or collection item property.".into(),
                    },
                    VerbDescriptor {
                        verb: "run".into(),
                        supports_dry_run: true,
                        convergence_watch: String::new(),
                        description: "Invoke an executable (`access=exec`) capability action (e.g. `clock.sync`, `clipboard.clear`).".into(),
                    },
                ],
                examples: vec![
                    ExampleDescriptor {
                        intent: "List all active host capability namespaces".into(),
                        cli: "s2 capabilities".into(),
                        web: "GET /api/this/capabilities".into(),
                    },
                    ExampleDescriptor {
                        intent: "Filter writable capabilities under `system.audio`".into(),
                        cli: "s2 capabilities where namespace startswith system.audio and access=rw".into(),
                        web: "GET /api/this/capabilities?q=where%20namespace%20startswith%20system.audio%20and%20access=rw".into(),
                    },
                    ExampleDescriptor {
                        intent: "Inspect full parameter schema for a single capability".into(),
                        cli: "s2 describe appearance.background.image".into(),
                        web: "POST /api/exec {\"cmd\":\"describe appearance.background.image\"}".into(),
                    },
                ],
                json_schema: linqr_wire::Questions::schema(&linqr::prelude::Permit::<NamespaceCapabilityRow>::unrestricted()),
            }
        }
        CanonicalDomain::Memory => {
            let fields = build_fields::<MemoryPool>(|name| match name {
                "id" => (false, "Stable pool key (dram-system, commit-system, vram-gpu-0, shared-gpu-0)"),
                "name" => (false, "Human-readable memory pool & hardware adapter label"),
                "medium" => (false, "Physical/logical backing class: dram, vram (dedicated GPU), shared_gpu, or commit"),
                "adapter" => (false, "Backing controller ('system' or DXGI GPU name)"),
                "total_mb" => (false, "Total pool capacity or OS budget in MiB"),
                "used_mb" => (false, "Currently allocated/resident memory in MiB"),
                "available_mb" => (false, "Allocatable headroom in MiB (`0` when `measurement_kind=capacity_only` — never fabricated)"),
                "reported_free_mb" => (false, "Directly reported free memory in MiB when native backend exposes it (e.g. `nvidia-smi` `memory.free`)"),
                "reserved_mb" => (false, "Driver or firmware reserved memory in MiB when distinguishable (`total - used - free`)"),
                "os_budget_mb" => (false, "OS allocation budget in MiB when reported (e.g. DXGI `Budget`)"),
                "measurement_kind" => (false, "Measurement scope (`direct_free` | `computed_from_usage` | `os_budget` | `capacity_only`)"),
                "measurement_source" => (false, "Native telemetry source identifier (e.g. `linux:nvidia-smi`, `linux:drm_sysfs`, `win32:pdh_gpu_adapter_memory`)"),
                "available_measured" => (true, "True when live usage/free counters were measured; false for `capacity_only` pools"),
                "usage_ratio" => (true, "Synthesized utilization ratio (0.0..=1.0; `0.0` when `!available_measured`)"),
                "pressure" => (true, "Synthesized pressure band (ok | elevated | high | critical)"),
                "dedicated" => (true, "Synthesized true for physical DRAM and discrete GPU VRAM"),
                _ => (false, "Memory pool attribute"),
            });
            DomainDescriptor {
                domain: "memory".into(),
                aliases: domain.aliases().iter().map(|s| (*s).into()).collect(),
                archetype: Archetype::pool_and_claims.as_str().into(),
                summary: "Double-count-free physical DRAM, OS commit pool, and live DXGI GPU dedicated VRAM & shared GPU aperture pools.".into(),
                adapter: adapter.adapter_id.clone(),
                elevation_state: elev,
                active_capabilities: adapter.capabilities.clone(),
                supports_point_lookup: true,
                supports_watch: true,
                sub_collections: vec![SubCollectionDescriptor {
                    name: "pools".into(),
                    usage: "s2 memory having pools where medium=vram and available_mb ge 4096".into(),
                    description: "Memory pool collection supporting scoped multi-field element predicates.".into(),
                    fields: fields.clone(),
                }],
                fields,
                verbs: Vec::new(),
                examples: vec![
                    ExampleDescriptor {
                        intent: "Inspect all DRAM, commit, and GPU VRAM pools".into(),
                        cli: "s2 memory".into(),
                        web: "GET /api/this/memory".into(),
                    },
                    ExampleDescriptor {
                        intent: "Find dedicated GPU VRAM pools with >= 4 GiB free".into(),
                        cli: "s2 memory having pools where medium=vram and available_mb ge 4096".into(),
                        web: "GET /api/this/memory?q=where%20medium=vram%20and%20available_mb%20ge%204096".into(),
                    },
                ],
                json_schema: linqr_wire::Questions::schema(&linqr::prelude::Permit::<MemoryPool>::unrestricted()),
            }
        }
        CanonicalDomain::Storage => {
            let fields = build_fields::<StorageVolume>(|name| match name {
                "id" => (false, "Normalized volume identifier (e.g. 'c', 'e')"),
                "mount" => (false, "Root mount path (e.g. 'C:\\')"),
                "label" => (false, "Filesystem volume label"),
                "filesystem" => (false, "Filesystem type (NTFS, ReFS, FAT32, exFAT)"),
                "bus" => (false, "Physical storage bus (nvme, sata, usb, raid, virtual_bus)"),
                "removable" => (false, "True for hot-pluggable / removable media"),
                "readonly" => (false, "True when mounted read-only or write-protected"),
                "vss_capable" => (true, "Synthesized capability facet: supports Windows Volume Shadow Copy"),
                "total_mb" => (false, "Total volume capacity in MiB"),
                "used_mb" => (true, "Synthesized used capacity in MiB"),
                "available_mb" => (false, "Caller-allocatable free space in MiB"),
                "usage_ratio" => (true, "Synthesized capacity ratio (0.0..=1.0)"),
                "pressure" => (true, "Synthesized capacity pressure (ok | elevated | high | critical)"),
                _ => (false, "Storage volume attribute"),
            });
            DomainDescriptor {
                domain: "storage".into(),
                aliases: domain.aliases().iter().map(|s| (*s).into()).collect(),
                archetype: Archetype::pool_and_claims.as_str().into(),
                summary: "Mounted storage volumes correlated with physical transport bus (NVMe/SATA/USB), VSS snapshot capability, and synthesized space pressure.".into(),
                adapter: adapter.adapter_id.clone(),
                elevation_state: elev,
                active_capabilities: adapter.capabilities.clone(),
                supports_point_lookup: true,
                supports_watch: true,
                fields,
                sub_collections: Vec::new(),
                verbs: Vec::new(),
                examples: vec![ExampleDescriptor {
                    intent: "List NVMe or USB volumes with > 100 GiB free".into(),
                    cli: "s2 storage where available_mb ge 102400 orderby available_mb desc".into(),
                    web: "GET /api/this/storage?q=where%20available_mb%20ge%20102400".into(),
                }],
                json_schema: linqr_wire::Questions::schema(&linqr::prelude::Permit::<StorageVolume>::unrestricted()),
            }
        }
        CanonicalDomain::Devices => {
            let fields = build_fields::<DeviceRecord>(|name| match name {
                "id" => (false, "Compact stable device identifier"),
                "parent_id" => (false, "Parent hardware node id in the `devices` topology tree"),
                "name" => (false, "Friendly hardware device name from SetupAPI / DXGI"),
                "class" => (false, "Normalized hardware class (gpu, storage, net, usb, display, audio, input, bluetooth, system)"),
                "vendor" => (false, "Hardware manufacturer / vendor"),
                "binding" => (true, "Synthesized driver state (bound | degraded | unbound) from Win32 ConfigManager"),
                "problem_code" => (false, "Win32 CM_PROB_* code (0 = healthy; non-zero = Device Manager fault)"),
                "problem_reason" => (true, "Synthesized human-readable Win32 CM_PROB_* problem explanation"),
                "port.connector" => (true, "Synthesized physical geometry (pcie | m2_nvme | usb_c | usb_a | sata | display_out | wireless | internal)"),
                "bus.family" => (false, "Underlying transport bus family"),
                "bus.speed_mbps" => (false, "Current negotiated link speed in Mbps (when observable)"),
                "bus.max_mbps" => (false, "Maximum rated device/link speed in Mbps (when observable)"),
                "bus.bottlenecked" => (true, "Synthesized true when negotiated speed_mbps < rated max_mbps"),
                "link_detail" => (false, "Human-readable negotiated vs rated link physics (e.g. PCIe Gen4 x16, 1000 / 2500 Mbps, USB 2.0 (480 / 5000 Mbps))"),
                "vram_mb" => (false, "Dedicated GPU VRAM in MiB (correlated from DXGI for class=gpu)"),
                "driver_service" => (false, "Backing kernel/user service id in `services` domain"),
                "driver_version" => (false, "Installed driver version string from SetupAPI/PnP"),
                "driver_date" => (false, "Installed driver release date"),
                "export_target" => (false, "Cross-domain exported resource handle (e.g. memory/vram-gpu-0, storage/c)"),
                "native_instance_id" => (false, "Native Windows PnP Device Instance Path for `inspect --native`"),
                _ => (false, "Device topology attribute"),
            });
            let export_fields = build_fields::<DeviceExport>(|name| match name {
                "id" => (false, "Export edge identifier"),
                "device_id" => (false, "Parent device id"),
                "domain" => (false, "Exported target S² domain (memory, storage, sockets)"),
                "target_id" => (false, "Target entity id in the exported domain"),
                _ => (false, "Export relation field"),
            });
            DomainDescriptor {
                domain: "devices".into(),
                aliases: domain.aliases().iter().map(|s| (*s).into()).collect(),
                archetype: Archetype::topology_and_bindings.as_str().into(),
                summary: "Unified hardware topology across SetupAPI/CfgMgr32 parent trees, DXGI GPUs, PCIe/NIC/USB link physics, decoded driver health bindings, and cross-domain exports.".into(),
                adapter: adapter.adapter_id.clone(),
                elevation_state: elev,
                active_capabilities: adapter.capabilities.clone(),
                supports_point_lookup: true,
                supports_watch: true,
                fields,
                sub_collections: vec![SubCollectionDescriptor {
                    name: "exports".into(),
                    usage: "s2 devices having exports where domain=memory".into(),
                    description: "Cross-domain resources exported by hardware devices (e.g. GPUs exporting VRAM pools, disks exporting storage volumes).".into(),
                    fields: export_fields,
                }],
                verbs: Vec::new(),
                examples: vec![
                    ExampleDescriptor {
                        intent: "Inspect GPUs with PCIe link physics, VRAM, and driver versions".into(),
                        cli: "s2 devices where class=gpu select id,name,vendor,link_detail,vram_mb,driver_service,driver_version".into(),
                        web: "GET /api/this/devices?q=where%20class=gpu".into(),
                    },
                    ExampleDescriptor {
                        intent: "Detect PCIe, NIC (e.g. 2.5GbE at 1GbE), or USB-C link speed bottlenecks and degraded drivers".into(),
                        cli: "s2 devices where binding=degraded or bus.bottlenecked select id,name,port.connector,link_detail,problem_reason".into(),
                        web: "GET /api/this/devices?q=where%20binding=degraded%20or%20bus.bottlenecked".into(),
                    },
                    ExampleDescriptor {
                        intent: "Trace storage hardware devices exporting mounted volumes".into(),
                        cli: "s2 devices having exports where domain=storage select id,parent_id,name,link_detail,export_target".into(),
                        web: "GET /api/this/devices?q=having%20exports%20where%20domain=storage".into(),
                    },
                ],
                json_schema: linqr_wire::Questions::schema(&linqr::prelude::Permit::<DeviceRecord>::unrestricted()),
            }
        }
        CanonicalDomain::Services => {
            let fields = build_fields::<ServiceRecord>(|name| match name {
                "id" => (false, "Short Win32 SCM service key (O(1) point lookup, e.g. EventLog, Dhcp, Spooler)"),
                "display_name" => (false, "Human display title of the service"),
                "description" => (false, "Semantic explanation of what the service manages (from SCM + fallback synthesis)"),
                "category" => (true, "Synthesized functional subsystem (network | security | storage | graphics_audio | desktop_shell | virtualization_containers | telemetry_update | hardware_driver | core_os | application)"),
                "status" => (false, "Normalized runtime state (up | down | starting | stopping | paused)"),
                "start_mode" => (false, "Configured boot policy (auto | delayed_auto | manual | disabled)"),
                "autostart" => (true, "Synthesized true when start_mode is auto or delayed_auto"),
                "service_kind" => (false, "Execution isolation model (own_process | shared_process | user_service | kernel_driver | fs_driver)"),
                "pid" => (false, "Hosting OS process ID when running (links to `processes` id)"),
                "can_stop" => (false, "True when the running service currently accepts stop/restart control codes"),
                "exit_code" => (false, "Last Win32 exit status code (0 = clean)"),
                "exit_code_meaning" => (true, "Empty when exit_code=0; otherwise semantic Win32 error description"),
                "crashed" => (true, "Synthesized true when an autostart service is down with a non-benign error exit code"),
                "trigger_started" => (false, "True when configured with SCM start triggers (on-demand activation)"),
                "recovery_action" => (false, "First-failure SCM recovery action (none | restart | run_command | reboot | unknown)"),
                "depends_on_count" => (false, "Direct declared upstream service dependencies"),
                "dependents_running" => (false, "Transitive count of active downstream services impacted if stopped/restarted — matches dry-run blast_radius_count"),
                "working_set_mb" => (false, "Resident physical RAM working set in MiB for the hosting service process"),
                "listening_ports" => (false, "Count of active listening TCP/UDP sockets owned by this service's PID"),
                "exposure" => (true, "Broadest network exposure scope across sockets owned by this service (none | loopback | lan | wildcard | public)"),
                "binary_path" => (false, "Backing executable command line or driver image path"),
                "account" => (false, "Security principal / logon account under which the service runs"),
                "elevation_required" => (true, "Synthesized true when mutating this service requires admin elevation for current caller"),
                _ => (false, "Service lifecycle attribute"),
            });
            let dep_fields = build_fields::<ServiceDependency>(|name| match name {
                "id" => (false, "Dependency edge identifier"),
                "service_id" => (false, "Dependent service id (`service` alias in where clauses)"),
                "target_id" => (false, "Upstream required service or driver id (`target` alias in where clauses)"),
                _ => (false, "Service dependency relation field"),
            });
            DomainDescriptor {
                domain: "services".into(),
                aliases: domain.aliases().iter().map(|s| (*s).into()).collect(),
                archetype: Archetype::lifecycle_entities.as_str().into(),
                summary: "Win32 Service Control Manager (SCM) services enriched with semantic descriptions, dependency graphs, blast-radius counts, memory/socket exposure correlation, transactional verbs, and reactive watch streams.".into(),
                adapter: adapter.adapter_id.clone(),
                elevation_state: elev,
                active_capabilities: adapter.capabilities.clone(),
                supports_point_lookup: true,
                supports_watch: true,
                fields,
                sub_collections: vec![SubCollectionDescriptor {
                    name: "dependencies".into(),
                    usage: "s2 services having dependencies where target=RpcSs".into(),
                    description: "Direct declared service dependency edges (`service_id` depends on `target_id`); note `dependents_running` / `blast_radius_count` measures full transitive active impact".into(),
                    fields: dep_fields,
                }],
                verbs: vec![
                    VerbDescriptor {
                        verb: "start".into(),
                        supports_dry_run: true,
                        convergence_watch: "then watch service <id> where status=up within 5s".into(),
                        description: "Starts a stopped service and optionally awaits `status=up` convergence.".into(),
                    },
                    VerbDescriptor {
                        verb: "stop".into(),
                        supports_dry_run: true,
                        convergence_watch: "then watch service <id> where status=down within 5s".into(),
                        description: "Stops an active service cleanly, reporting running dependent blast radius in the receipt.".into(),
                    },
                    VerbDescriptor {
                        verb: "restart".into(),
                        supports_dry_run: true,
                        convergence_watch: "then watch service <id> where status=up within 5s".into(),
                        description: "Stops then starts a service with blast-radius reporting and race-free convergence verification.".into(),
                    },
                    VerbDescriptor {
                        verb: "enable".into(),
                        supports_dry_run: true,
                        convergence_watch: "then watch service <id> where start_mode=auto within 5s".into(),
                        description: "Configures a service boot policy to automatic startup (`auto`).".into(),
                    },
                    VerbDescriptor {
                        verb: "disable".into(),
                        supports_dry_run: true,
                        convergence_watch: "then watch service <id> where start_mode=disabled within 5s".into(),
                        description: "Disables a service boot policy (`disabled`) and reports running dependent blast radius.".into(),
                    },
                ],
                examples: vec![
                    ExampleDescriptor {
                        intent: "Point-lookup one service with its full semantic description, memory, and recovery policy".into(),
                        cli: "s2 service EventLog".into(),
                        web: "GET /api/this/services/EventLog".into(),
                    },
                    ExampleDescriptor {
                        intent: "Find services that depend on a critical upstream service (blast-radius discovery)".into(),
                        cli: "s2 services having dependencies where target=RpcSs select id,status,dependents_running,description".into(),
                        web: "GET /api/this/services?q=having%20dependencies%20where%20target=RpcSs".into(),
                    },
                    ExampleDescriptor {
                        intent: "Find running services exposed on wildcard sockets sorted by memory usage".into(),
                        cli: "s2 services where status=up and exposure=wildcard orderby working_set_mb desc select id,display_name,listening_ports,working_set_mb,exposure".into(),
                        web: "GET /api/this/services?q=where%20status=up%20and%20exposure=wildcard%20orderby%20working_set_mb%20desc".into(),
                    },
                    ExampleDescriptor {
                        intent: "Dry-run plan enabling, disabling, or restarting a service with blast-radius check".into(),
                        cli: "s2 service Spooler disable --dry-run".into(),
                        web: "POST /api/exec {\"cmd\":\"service Spooler disable --dry-run\"}".into(),
                    },
                    ExampleDescriptor {
                        intent: "Stream live service lifecycle state changes".into(),
                        cli: "s2 watch services where status=up take 5".into(),
                        web: "GET /api/watch/services?q=where%20status=up&take=5".into(),
                    },
                ],
                json_schema: linqr_wire::Questions::schema(&linqr::prelude::Permit::<ServiceRecord>::unrestricted()),
            }
        }
        CanonicalDomain::Processes => {
            let fields = build_fields::<ProcessRecord>(|name| match name {
                "id" => (false, "OS Process ID (PID, O(1) key)"),
                "parent_pid" => (false, "Parent Process ID (PPID)"),
                "name" => (false, "Executable image basename"),
                "status" => (false, "Execution status (running | system_idle)"),
                "working_set_mb" => (false, "Resident physical RAM working set in MiB"),
                "private_mb" => (false, "Committed private memory bytes in MiB"),
                "threads" => (false, "Active OS thread count"),
                "memory_share" => (true, "Synthesized fraction of total host DRAM held by this process (0.0..=1.0)"),
                "exe_path" => (false, "Full filesystem path to executable image (when permitted by caller token)"),
                _ => (false, "Process attribute"),
            });
            DomainDescriptor {
                domain: "processes".into(),
                aliases: domain.aliases().iter().map(|s| (*s).into()).collect(),
                archetype: Archetype::lifecycle_entities.as_str().into(),
                summary: "Active OS processes with resident working-set memory, private commit, thread counts, synthesized DRAM share, and live spawn/exit watch streams.".into(),
                adapter: adapter.adapter_id.clone(),
                elevation_state: elev,
                active_capabilities: adapter.capabilities.clone(),
                supports_point_lookup: true,
                supports_watch: true,
                fields,
                sub_collections: Vec::new(),
                verbs: Vec::new(),
                examples: vec![ExampleDescriptor {
                    intent: "Top 10 memory-consuming processes".into(),
                    cli: "s2 processes orderby working_set_mb desc take 10 select id,name,working_set_mb,threads".into(),
                    web: "GET /api/this/processes?q=orderby%20working_set_mb%20desc%20take%2010".into(),
                }],
                json_schema: linqr_wire::Questions::schema(&linqr::prelude::Permit::<ProcessRecord>::unrestricted()),
            }
        }
        CanonicalDomain::Sockets => {
            let fields = build_fields::<SocketBinding>(|name| match name {
                "id" => (false, "Composite socket endpoint key"),
                "protocol" => (false, "Transport protocol (tcp | udp)"),
                "local_addr" => (false, "Bound local IPv4 or IPv6 address"),
                "port" => (false, "Local TCP/UDP port number"),
                "state" => (false, "Socket state (listen | established | bound | other)"),
                "pid" => (false, "Owning OS process ID (null when hidden from an unprivileged caller)"),
                "process_name" => (false, "Correlated executable name owning the socket"),
                "exposure" => (true, "Synthesized network reachability (loopback | lan | wildcard | public)"),
                _ => (false, "Socket binding attribute"),
            });
            DomainDescriptor {
                domain: "sockets".into(),
                aliases: domain.aliases().iter().map(|s| (*s).into()).collect(),
                archetype: Archetype::topology_and_bindings.as_str().into(),
                summary: "Active TCP/UDP listening and bound sockets correlated to owning PIDs and synthesized network exposure scope (loopback vs LAN vs wildcard).".into(),
                adapter: adapter.adapter_id.clone(),
                elevation_state: elev,
                active_capabilities: adapter.capabilities.clone(),
                supports_point_lookup: false,
                supports_watch: true,
                fields,
                sub_collections: Vec::new(),
                verbs: Vec::new(),
                examples: vec![ExampleDescriptor {
                    intent: "Find TCP ports exposed beyond localhost (wildcard or LAN)".into(),
                    cli: "s2 sockets where state=listen and exposure ne loopback orderby port asc".into(),
                    web: "GET /api/this/sockets?q=where%20state=listen%20and%20exposure%20ne%20loopback".into(),
                }],
                json_schema: linqr_wire::Questions::schema(&linqr::prelude::Permit::<SocketBinding>::unrestricted()),
            }
        }
        CanonicalDomain::Metrics => {
            let fields = build_fields::<MetricSample>(|name| match name {
                "id" => (false, "Signal identifier (cpu.total, memory.dram, memory.commit, gpu.vram, storage.peak)"),
                "subsystem" => (false, "Subsystem category (compute, memory, gpu, storage)"),
                "utilization_ratio" => (true, "Normalized instantaneous utilization/saturation (0.0..=1.0)"),
                "pressure" => (true, "Synthesized saturation band (ok | elevated | high | critical)"),
                "current_value" => (false, "Current measured usage value"),
                "capacity_value" => (false, "Total subsystem capacity"),
                "unit" => (false, "Measurement unit (ratio, MiB, GiB, count)"),
                "detail" => (false, "Human-readable telemetry summary"),
                _ => (false, "Signal attribute"),
            });
            DomainDescriptor {
                domain: "metrics".into(),
                aliases: domain.aliases().iter().map(|s| (*s).into()).collect(),
                archetype: Archetype::signals_and_streams.as_str().into(),
                summary: "Single-turn normalized saturation ratios (0.0..=1.0) across CPU compute, DRAM, commit, GPU VRAM, and storage without raw counter delta math.".into(),
                adapter: adapter.adapter_id.clone(),
                elevation_state: elev,
                active_capabilities: adapter.capabilities.clone(),
                supports_point_lookup: true,
                supports_watch: true,
                fields,
                sub_collections: Vec::new(),
                verbs: Vec::new(),
                examples: vec![ExampleDescriptor {
                    intent: "Check live CPU, RAM, and GPU saturation signals".into(),
                    cli: "s2 metrics".into(),
                    web: "GET /api/this/metrics".into(),
                }],
                json_schema: linqr_wire::Questions::schema(&linqr::prelude::Permit::<MetricSample>::unrestricted()),
            }
        }
    }
}
