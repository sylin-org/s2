use s2_spec::AdapterInfo;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AskMatch {
    pub rank: usize,
    pub score: f64,
    pub domain: String,
    pub intent: String,
    pub cli: String,
    pub web: String,
    pub target: String,
    pub auth_status: String,
    pub schema_cmd: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AskResponse {
    pub query: String,
    pub cold_inert: bool,
    pub target: String,
    pub matches: Vec<AskMatch>,
    pub tip: String,
}

struct CatalogEntry {
    domain: &'static str,
    requires_elevation: bool,
    intent: &'static str,
    cli: &'static str,
    web: &'static str,
    keywords: &'static [&'static str],
}

const CATALOG: &[CatalogEntry] = &[
    CatalogEntry {
        domain: "this",
        requires_elevation: false,
        intent: "Instant single-turn host triage summary (OS, CPU, RAM, GPU VRAM, storage, services, sockets, anomalies)",
        cli: "s2 this",
        web: "GET /api/v1/s2?c=this",
        keywords: &[
            "host", "summary", "overview", "sysinfo", "system", "info", "orientation", "triage",
            "machine", "specs", "hardware", "os", "windows", "uptime", "cpu",
        ],
    },
    CatalogEntry {
        domain: "card",
        requires_elevation: false,
        intent: "Inspect this host's compact MachineCard (OS, distro, CPU, DRAM, GPU/VRAM, storage buses, capabilities, health)",
        cli: "s2 card",
        web: "GET /api/v1/s2?c=card",
        keywords: &[
            "card", "machinecard", "spec", "identity", "mdns", "compact", "capabilities",
            "profile", "fingerprint",
        ],
    },
    CatalogEntry {
        domain: "lan",
        requires_elevation: false,
        intent: "Query discovered LAN peer MachineCards zero-TCP via mDNS (e.g. count machines with less than 8 GiB RAM)",
        cli: "s2 lan cards where dram_mb lt 8192 count",
        web: "GET /api/v1/s2?c=lan%20cards%20where%20dram_mb%20lt%208192%20count",
        keywords: &[
            "lan", "cards", "fleet", "peers", "nodes", "machines", "hosts", "mdns", "discover",
            "discovery", "count", "less", "8gb", "dram_mb", "ram", "inventory",
        ],
    },
    CatalogEntry {
        domain: "lan",
        requires_elevation: false,
        intent: "List cryptographically verified LAN machines on Koi Certmesh",
        cli: "s2 lan cards where trust=verified",
        web: "GET /api/v1/s2?c=lan%20cards%20where%20trust=verified",
        keywords: &[
            "lan", "cards", "verified", "trust", "certmesh", "koi", "cryptographic",
            "cryptographically", "authenticated", "peers", "https", "mesh",
        ],
    },
    CatalogEntry {
        domain: "lan",
        requires_elevation: false,
        intent: "Evaluate which verified fleet host is suitable for an inference, encoding, or build workload (read-only)",
        cli: "s2 lan/all suitable inference vram=12GiB ram=16GiB",
        web: "GET /api/v1/s2?c=lan/all%20suitable%20inference%20vram=12GiB%20ram=16GiB",
        keywords: &[
            "suitable", "recommend", "recommendation", "workload", "inference", "encoding",
            "transcode", "build", "compile", "which", "machine", "placement", "lan", "fleet",
        ],
    },
    CatalogEntry {
        domain: "lan",
        requires_elevation: false,
        intent: "Fan out a doctor anomaly audit or domain query across all discovered LAN peer hosts",
        cli: "s2 lan/all doctor",
        web: "POST /api/v1/s2 {\"c\":\"lan/all doctor\"}",
        keywords: &[
            "lan", "fleet", "all", "fanout", "remote", "peers", "nodes", "machines", "doctor",
            "health", "audit", "across", "cluster",
        ],
    },
    CatalogEntry {
        domain: "this",
        requires_elevation: false,
        intent: "Capture a point-in-time host baseline snapshot (memory, sockets, services, processes, anomalies) to JSON",
        cli: "s2 snapshot baseline.json",
        web: "POST /api/v1/s2 {\"c\":\"snapshot\"}",
        keywords: &[
            "snapshot", "baseline", "capture", "save", "checkpoint", "freeze", "before", "state",
        ],
    },
    CatalogEntry {
        domain: "this",
        requires_elevation: false,
        intent: "Compare live host state against a saved baseline snapshot JSON to detect drift",
        cli: "s2 diff baseline.json",
        web: "POST /api/v1/s2 {\"c\":\"diff baseline.json\"}",
        keywords: &[
            "diff", "drift", "compare", "changed", "changes", "delta", "baseline", "after",
            "regression",
        ],
    },
    CatalogEntry {
        domain: "this",
        requires_elevation: false,
        intent: "Why is a service unreachable or slow — full-stack horizontal (Koi) + vertical (S²) trace",
        cli: "s2 explain <target>",
        web: "GET /api/v1/s2?c=explain%20<target>",
        keywords: &[
            "explain", "trace", "unreachable", "why", "koi", "route", "routes", "horizontal",
            "vertical", "full-stack", "proxy", "https", "debug", "troubleshoot", "slow",
        ],
    },
    CatalogEntry {
        domain: "doctor",
        requires_elevation: false,
        intent: "Audit host for synthetic anomalies, driver errors, USB/link bottlenecks, crashed services, and exposed ports",
        cli: "s2 doctor",
        web: "GET /api/v1/s2?c=doctor",
        keywords: &[
            "doctor", "health", "anomaly", "anomalies", "issues", "problems", "audit", "broken",
            "diagnose", "check", "warnings", "errors", "bottleneck", "wtf",
        ],
    },
    CatalogEntry {
        domain: "memory",
        requires_elevation: false,
        intent: "Inspect all physical DRAM, OS commit, and dedicated GPU VRAM / shared GPU memory pools",
        cli: "s2 memory",
        web: "GET /api/v1/s2?c=memory",
        keywords: &[
            "memory", "ram", "dram", "pools", "commit", "pagefile", "swap", "free", "available",
            "pressure", "usage",
        ],
    },
    CatalogEntry {
        domain: "memory",
        requires_elevation: false,
        intent: "Query dedicated GPU VRAM capacity and available video memory",
        cli: "s2 memory where medium=vram",
        web: "GET /api/v1/s2?c=memory%20where%20medium=vram",
        keywords: &[
            "vram", "gpu", "video", "graphics", "cuda", "dedicated", "memory", "nvidia", "amd",
            "intel", "dxgi", "llm", "fit",
        ],
    },
    CatalogEntry {
        domain: "storage",
        requires_elevation: false,
        intent: "List mounted disks and storage volumes with NVMe/SATA/USB bus, filesystem, free space, and VSS capability",
        cli: "s2 storage orderby available_mb desc",
        web: "GET /api/v1/s2?c=storage%20orderby%20available_mb%20desc",
        keywords: &[
            "storage", "disk", "disks", "drive", "drives", "volume", "volumes", "space", "free",
            "ntfs", "nvme", "ssd", "vss", "snapshot", "filesystem", "mount",
        ],
    },
    CatalogEntry {
        domain: "devices",
        requires_elevation: false,
        intent: "Inspect GPU hardware adapters, vendors, VRAM, and kernel driver service bindings",
        cli: "s2 devices where class=gpu select id,name,vendor,vram_mb,binding,driver_service",
        web: "GET /api/v1/s2?c=devices%20where%20class=gpu",
        keywords: &[
            "gpu", "graphics", "display", "card", "adapter", "video", "nvidia", "radeon", "arc",
            "vram", "pci", "pcie", "driver",
        ],
    },
    CatalogEntry {
        domain: "devices",
        requires_elevation: false,
        intent: "Find PCIe, NIC (e.g. 2.5GbE at 1GbE), or USB-C physical link speed bottlenecks",
        cli: "s2 devices where bus.bottlenecked",
        web: "GET /api/v1/s2?c=devices%20where%20bus.bottlenecked",
        keywords: &[
            "device", "devices", "pcie", "nic", "ethernet", "2.5gbe", "usb", "usb-c", "usbc",
            "bottleneck", "bottlenecked", "slow", "cable", "speed", "link", "bandwidth", "gen4",
        ],
    },
    CatalogEntry {
        domain: "devices",
        requires_elevation: false,
        intent: "Find degraded/faulting Device Manager drivers with decoded CM_PROB_* problem reasons",
        cli: "s2 devices where binding=degraded or bus.bottlenecked",
        web: "GET /api/v1/s2?c=devices%20where%20binding=degraded%20or%20bus.bottlenecked",
        keywords: &[
            "device", "devices", "driver", "degraded", "fault", "problem", "error", "hardware",
            "cm_prob", "code43", "uninstalled",
        ],
    },
    CatalogEntry {
        domain: "devices",
        requires_elevation: false,
        intent: "Trace hardware parent topology and storage devices exporting mounted volumes",
        cli: "s2 devices having exports where domain=storage",
        web: "GET /api/v1/s2?c=devices%20having%20exports%20where%20domain=storage",
        keywords: &[
            "exports", "cross-domain", "topology", "parent", "tree", "storage", "controller",
            "bindings", "device", "having",
        ],
    },
    CatalogEntry {
        domain: "devices",
        requires_elevation: false,
        intent: "Find hardware devices exporting cross-domain memory pools (e.g. GPU VRAM)",
        cli: "s2 devices having exports where domain=memory",
        web: "GET /api/v1/s2?c=devices%20having%20exports%20where%20domain=memory",
        keywords: &["exports", "cross-domain", "topology", "bindings", "device", "having"],
    },
    CatalogEntry {
        domain: "services",
        requires_elevation: false,
        intent: "List running Windows services with their semantic descriptions, categories, and PIDs",
        cli: "s2 services where status=up select id,display_name,category,pid,description take 25",
        web: "GET /api/v1/s2?c=services%20where%20status=up%20take%2025",
        keywords: &[
            "service", "services", "running", "active", "up", "scm", "daemon", "daemons",
            "background", "description", "what", "purpose",
        ],
    },
    CatalogEntry {
        domain: "services",
        requires_elevation: false,
        intent: "Filter services by semantic subsystem category (network, security, storage, virtualization_containers, etc.)",
        cli: "s2 services where category=network and status=up select id,display_name,pid,description",
        web: "GET /api/v1/s2?c=services%20where%20category=network%20and%20status=up",
        keywords: &[
            "network", "security", "firewall", "defender", "docker", "hyper-v", "wsl", "category",
            "service", "services", "dns", "dhcp", "ssh",
        ],
    },
    CatalogEntry {
        domain: "services",
        requires_elevation: false,
        intent: "Find autostart services that are currently stopped or crashed with non-zero exit codes",
        cli: "s2 services where autostart and status=down select id,display_name,exit_code,crashed,description",
        web: "GET /api/v1/s2?c=services%20where%20autostart%20and%20status=down",
        keywords: &[
            "crashed", "crash", "failed", "down", "stopped", "dead", "autostart", "exit", "service",
            "services",
        ],
    },
    CatalogEntry {
        domain: "services",
        requires_elevation: false,
        intent: "Find service dependencies and downstream blast radius for a critical service (e.g. RpcSs)",
        cli: "s2 services having dependencies where target=RpcSs",
        web: "GET /api/v1/s2?c=services%20having%20dependencies%20where%20target=RpcSs",
        keywords: &[
            "dependencies", "dependency", "dependents", "depends", "blast", "blast-radius",
            "radius", "impact", "rpcss", "having", "service", "services",
        ],
    },
    CatalogEntry {
        domain: "services",
        requires_elevation: false,
        intent: "Find running services exposed on wildcard/LAN ports sorted by memory usage",
        cli: "s2 services where status=up and exposure=wildcard orderby working_set_mb desc",
        web: "GET /api/v1/s2?c=services%20where%20status=up%20and%20exposure=wildcard%20orderby%20working_set_mb%20desc",
        keywords: &[
            "exposure", "wildcard", "lan", "listening", "ports", "working_set", "memory",
            "exposed", "service", "services", "network",
        ],
    },
    CatalogEntry {
        domain: "services",
        requires_elevation: true,
        intent: "Plan or execute enabling/disabling a service boot policy with blast-radius check",
        cli: "s2 service <id> disable --dry-run",
        web: "POST /api/v1/s2 {\"c\":\"service <id> disable --dry-run\"}",
        keywords: &[
            "enable", "disable", "disabled", "boot", "startup", "start_mode", "autostart",
            "plan", "dry-run", "service", "mutate",
        ],
    },
    CatalogEntry {
        domain: "services",
        requires_elevation: false,
        intent: "Inspect a backing kernel driver service by its driver_service name (e.g. nvlddmkm, stornvme)",
        cli: "s2 service <driver_service>",
        web: "GET /api/v1/s2?c=service%20<driver_service>",
        keywords: &[
            "kernel", "driver", "driver_service", "kernel_driver", "sys", "nvlddmkm", "stornvme",
            "lookup", "service",
        ],
    },
    CatalogEntry {
        domain: "services",
        requires_elevation: true,
        intent: "Plan or execute a service restart with race-free status=up stream convergence receipt",
        cli: "s2 service <id> restart --dry-run",
        web: "POST /api/v1/s2 {\"c\":\"service <id> restart --dry-run\"}",
        keywords: &[
            "restart", "start", "stop", "reload", "bounce", "mutate", "plan", "dry-run", "service",
            "converge",
        ],
    },
    CatalogEntry {
        domain: "processes",
        requires_elevation: false,
        intent: "Find top memory-consuming running processes sorted by working set RAM",
        cli: "s2 processes orderby working_set_mb desc take 10 select id,name,working_set_mb,private_mb,threads",
        web: "GET /api/v1/s2?c=processes%20orderby%20working_set_mb%20desc%20take%2010",
        keywords: &[
            "process", "processes", "ps", "top", "hog", "memory", "ram", "pid", "running", "apps",
            "executable", "threads", "leak",
        ],
    },
    CatalogEntry {
        domain: "sockets",
        requires_elevation: false,
        intent: "List listening TCP/UDP ports exposed to LAN or wildcard (0.0.0.0 / ::) with owning process",
        cli: "s2 sockets where state=listen and exposure ne loopback orderby port asc",
        web: "GET /api/v1/s2?c=sockets%20where%20state=listen%20and%20exposure%20ne%20loopback",
        keywords: &[
            "port", "ports", "socket", "sockets", "listen", "listening", "open", "exposed",
            "exposure", "wildcard", "lan", "public", "netstat", "tcp", "udp", "firewall", "network",
        ],
    },
    CatalogEntry {
        domain: "metrics",
        requires_elevation: false,
        intent: "Read normalized saturation ratios (0.0..1.0) for CPU, DRAM, commit, GPU VRAM, and storage",
        cli: "s2 metrics",
        web: "GET /api/v1/s2?c=metrics",
        keywords: &[
            "metrics", "cpu", "load", "utilization", "saturation", "telemetry", "pressure",
            "performance", "signals", "percentage",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "List and filter active Tier-0 `system.*` capability namespaces, monikers, access modes, and OS backends",
        cli: "s2 capabilities",
        web: "GET /api/v1/s2?c=capabilities",
        keywords: &[
            "capabilities", "capability", "caps", "ns", "namespace", "namespaces", "monikers",
            "control", "controls", "available", "supported", "system",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "Inspect audio volume, mute state, playback/recording devices, or set per-device volume",
        cli: "s2 audio.devices select id,name,direction,volume,muted",
        web: "GET /api/v1/s2?c=audio.devices%20select%20id,name,direction,volume,muted",
        keywords: &[
            "audio", "volume", "sound", "mute", "muted", "unmute", "speaker", "speakers",
            "headphones", "headset", "mic", "microphone", "playback", "recording", "wasapi",
            "pipewire", "pulseaudio",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "Read or update desktop theme (dark/light), wallpaper image + fit, background color, or foreground color",
        cli: "s2 set appearance.theme dark",
        web: "GET /api/v1/s2?c=appearance",
        keywords: &[
            "appearance", "theme", "dark", "light", "wallpaper", "background", "foreground",
            "color", "accent", "desktop", "cover", "contain",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: true,
        intent: "Inspect UTC/local clock, timezone, NTP sync status, or trigger NTP clock synchronization",
        cli: "s2 clock",
        web: "GET /api/v1/s2?c=clock",
        keywords: &[
            "clock", "time", "utc", "local", "timezone", "tz", "ntp", "sync", "chrony",
            "w32time", "timesyncd", "date",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "Inspect clipboard MIME formats, read/write MIME-agnostic text or binary blobs, or clear clipboard",
        cli: "s2 clipboard.mime",
        web: "GET /api/v1/s2?c=clipboard.mime",
        keywords: &[
            "clipboard", "clip", "mime", "copy", "paste", "clear", "blob", "png", "image",
            "text", "secret",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "Stream real-time FFT audio spectrum frequency bands, RMS/peak levels, centroid, and beat detection",
        cli: "s2 watch audio.spectrum bins=24 layout=mono every 33ms",
        web: "GET /api/v1/s2?c=watch%20audio.spectrum%20bins=24%20layout=mono%20every%2033ms",
        keywords: &[
            "spectrum", "audio", "fft", "visualizer", "visualiser", "frequency", "frequencies",
            "bands", "bins", "bass", "mid", "treble", "beat", "rms", "peak", "centroid",
            "equalizer", "eq", "stereo", "surround", "watch", "stream",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "Inspect 4-ring capability authorization policy and live trust exposure (`off` | `local` | `mesh` | `lan`)",
        cli: "s2 capabilities select namespace,access,exposure",
        web: "GET /api/v1/s2?c=capabilities%20select%20namespace,access,exposure",
        keywords: &[
            "policy", "policies", "ring", "rings", "trust", "exposure", "permission",
            "permissions", "acl", "posture", "security", "local", "mesh", "lan", "off",
            "capabilities", "privacy", "clamp",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "List connected display monitors with resolution, position, refresh rate, DPI scale, and primary flag",
        cli: "s2 display.monitors select id,name,width,height,refresh_hz,primary",
        web: "GET /api/v1/s2?c=display.monitors",
        keywords: &[
            "display", "displays", "monitor", "monitors", "screen", "screens", "resolution",
            "refresh", "hz", "dpi", "scale", "primary", "multimonitor",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "Capture an image of the primary display or a keyed monitor (`screen.capture/<id>`), or watch live motion/luma frames",
        cli: "s2 get screen.capture width=640 mode=rgb --out shot.png",
        web: "GET /api/v1/s2?c=get%20screen.capture&format=raw",
        keywords: &[
            "screenshot", "screen", "capture", "display", "png", "jpeg", "snap", "grab", "monitor",
            "motion", "ambilight", "luma", "watch", "grayscale", "gray",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "Capture a compact 320px RGB thumbnail preview of the display",
        cli: "s2 get screen.preview --out preview.png",
        web: "GET /api/v1/s2?c=get%20screen.preview&format=raw",
        keywords: &[
            "preview", "thumbnail", "thumb", "display", "screen", "capture", "screenshot", "png",
            "quick", "small",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "Inspect or watch a live text-mode virtual console (`tty1..ttyN`) as Unicode/ANSI text or PNG",
        cli: "s2 console",
        web: "GET /api/v1/s2?c=console",
        keywords: &[
            "console", "tty", "tty1", "vt", "vts", "vcsa", "vcsu", "text", "terminal",
            "framebuffer", "headless", "login", "screen", "watch",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: true,
        intent: "Read or rename the host machine name (`s2 get system.name` / `s2 set system.name <name> --dry-run`)",
        cli: "s2 set system.name <name> --dry-run",
        web: "GET /api/v1/s2?c=get%20system.name",
        keywords: &[
            "hostname", "rename", "host", "name", "system", "machine", "change", "computer",
            "node", "hostnamectl", "fqdn",
        ],
    },
    CatalogEntry {
        domain: "services",
        requires_elevation: false,
        intent: "Stream live reactive events as services, processes, or sockets change state",
        cli: "s2 watch services take 5 within 10s",
        web: "GET /api/v1/s2?c=watch%20services%20take%205%20within%2010s",
        keywords: &[
            "watch", "stream", "events", "live", "reactive", "follow", "subscribe", "monitor",
            "sse", "changes", "tail",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "Check host power status, pending reboot-required reasons, and Wake-on-LAN NIC readiness (`system.power`)",
        cli: "s2 get power",
        web: "GET /api/v1/s2?c=get%20power",
        keywords: &[
            "power", "reboot", "reboot_required", "shutdown", "wol", "wake", "suspend", "sleep",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: true,
        intent: "Reboot or shut down the host cleanly with a receipt-safe delay (`system.power.reboot`, `system.power.shutdown`, `system.power.cancel`)",
        cli: "s2 run power.reboot delay=5s --dry-run",
        web: "POST /api/v1/s2 {\"c\":\"run power.reboot delay=5s --dry-run\"}",
        keywords: &[
            "reboot", "restart", "shutdown", "poweroff", "halt", "suspend", "sleep", "cancel",
            "power", "admin", "operations",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "Wake an offline machine on the LAN using a Wake-on-LAN magic packet (`system.power.wake`)",
        cli: "s2 run power.wake <host-or-mac> --dry-run",
        web: "POST /api/v1/s2 {\"c\":\"run power.wake <host-or-mac> --dry-run\"}",
        keywords: &["wake", "wol", "magic", "packet", "power", "turn", "boot", "offline"],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "Inspect active user login sessions and session uptime distinct from kernel uptime (`system.session.uptime`, `system.session.lock`)",
        cli: "s2 get session.uptime",
        web: "GET /api/v1/s2?c=get%20session.uptime",
        keywords: &["session", "sessions", "uptime", "login", "lock", "workstation", "user"],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: true,
        intent: "Inspect or restart the S² substrate daemon via its native OS supervisor (`system.substrate`, `system.substrate.restart`)",
        cli: "s2 run substrate.restart --dry-run",
        web: "POST /api/v1/s2 {\"c\":\"run substrate.restart --dry-run\"}",
        keywords: &["substrate", "s2", "daemon", "restart", "supervisor", "uptime", "version"],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: false,
        intent: "Query installed software packages and pending upgrades across any OS using LINQ (`system.packages`, `system.packages.updates`)",
        cli: "s2 fleet/all packages.updates where security=true",
        web: "GET /api/v1/s2?c=packages",
        keywords: &[
            "packages", "package", "pkg", "apt", "pacman", "apk", "xbps", "rpm-ostree", "flatpak",
            "nix", "winget", "software", "installed", "upgrade", "updates", "security",
        ],
    },
    CatalogEntry {
        domain: "capabilities",
        requires_elevation: true,
        intent: "Inspect auto-update status or trigger asynchronous software + firmware updates across a host or fleet (`system.update`, `system.update.run`, `watch update`)",
        cli: "s2 fleet/all run update.run --dry-run",
        web: "POST /api/v1/s2 {\"c\":\"fleet/all run update.run --dry-run\"}",
        keywords: &[
            "update", "updates", "auto-update", "firmware", "fwupdmgr", "uefi", "bios", "upgrade",
            "patch", "fleet", "watch",
        ],
    },
    CatalogEntry {
        domain: "processes",
        requires_elevation: false,
        intent: "Count processes by status",
        cli: "s2 processes groupby status aggregate count",
        web: "GET /api/v1/s2?c=processes%20groupby%20status%20aggregate%20count",
        keywords: &["groupby", "group_by", "aggregate", "grouped", "counts"],
    },
    CatalogEntry {
        domain: "processes",
        requires_elevation: false,
        intent: "Keep the largest process in each status",
        cli: "s2 processes per_group status orderby working_set_mb desc take 1",
        web: "GET /api/v1/s2?c=processes%20per_group%20status%20orderby%20working_set_mb%20desc%20take%201",
        keywords: &["per_group", "topk", "largest", "grouped"],
    },
    CatalogEntry {
        domain: "services",
        requires_elevation: false,
        intent: "Page through services and resume with the next cursor",
        cli: "s2 services orderby id take 10 page",
        web: "GET /api/v1/s2?c=services%20orderby%20id%20take%2010%20page",
        keywords: &["cursor", "page", "pagination", "next_cursor"],
    },
    CatalogEntry {
        domain: "lan",
        requires_elevation: false,
        intent: "Merge process counts globally across responding fleet peers",
        cli: "s2 fleet/all global processes groupby name aggregate count",
        web: "GET /api/v1/s2?c=fleet/all%20global%20processes%20groupby%20name%20aggregate%20count",
        keywords: &["global", "fleet", "aggregate", "peers"],
    },
    CatalogEntry {
        domain: "events",
        requires_elevation: false,
        intent: "Watch for three arrivals in a sliding ten-minute window",
        cli: "s2 watch events window 10m at_least 3",
        web: "GET /api/v1/s2?c=watch%20events%20window%2010m%20at_least%203",
        keywords: &["window", "sliding", "at_least", "arrivals"],
    },
    CatalogEntry {
        domain: "metrics",
        requires_elevation: false,
        intent: "Watch for a sustained metric threshold for ten seconds",
        cli: "s2 watch metrics where current_value gt 80 for 10s",
        web: "GET /api/v1/s2?c=watch%20metrics%20where%20current_value%20gt%2080%20for%2010s",
        keywords: &["sustained", "threshold", "duration"],
    },
    CatalogEntry {
        domain: "processes",
        requires_elevation: false,
        intent: "Read recorded process history from the local CLI with the history feature",
        cli: "s2 history processes orderby id take 10",
        web: "Local CLI only (--features history)",
        keywords: &["history", "recorded", "blackbox", "sqlite"],
    },
];

fn expand_synonyms(token: &str) -> &'static [&'static str] {
    match token {
        "ram" | "dram" => &["memory", "dram", "working_set"],
        "vram" | "cuda" => &["vram", "gpu", "video", "memory"],
        "gpu" | "graphics" | "video" => &["gpu", "vram", "graphics"],
        "hdd" | "ssd" | "nvme" | "disk" | "drive" => &["storage", "volume", "disk", "nvme"],
        "port" | "ports" | "netstat" | "listening" => &["sockets", "port", "listen", "exposure"],
        "svc" | "daemon" | "daemons" | "systemd" | "systemctl" => &["services", "service", "scm"],
        "ps" | "tasklist" | "top" | "htop" | "btop" => &["processes", "process", "metrics", "this"],
        "slow" | "cable" | "usbc" | "pcie" | "nic" | "ethernet" => {
            &["bottlenecked", "pcie", "nic", "usb-c", "speed", "devices"]
        }
        "depend" | "depends" | "dependency" | "dependencies" | "blast" => {
            &["dependencies", "blast-radius", "dependents", "services"]
        }
        "enable" | "disable" => &["enable", "disable", "start_mode", "service"],
        "kernel" => &["kernel", "driver", "driver_service", "service"],
        "broken" | "error" | "errors" | "issue" | "issues" | "problem" => {
            &["doctor", "degraded", "crashed", "anomaly"]
        }
        "follow" | "tail" | "subscribe" | "sse" => &["watch", "stream", "live"],
        "tty" | "vt" | "console" | "vcsa" | "vcsu" => &["console", "tty", "vts", "screen", "watch"],
        "hostname" | "rename" | "hostnamectl" => &["hostname", "rename", "name", "host", "machine"],
        "reboot" | "poweroff" | "shutdown" | "halt" | "suspend" => {
            &["power", "reboot", "shutdown", "suspend", "operations"]
        }
        "wol" | "wake" => &["wake", "wol", "power", "magic"],
        "substrate" => &["substrate", "daemon", "restart", "supervisor"],
        "apt" | "pacman" | "apk" | "xbps" | "winget" | "flatpak" | "pkg" | "rpm" => {
            &["packages", "package", "software", "updates", "upgrade"]
        }
        "firmware" | "bios" | "uefi" | "fwupd" | "patch" => {
            &["update", "updates", "firmware", "upgrade"]
        }
        "machines" | "hosts" | "fleet" | "peers" | "nodes" | "cluster" => {
            &["lan", "cards", "fleet", "peers", "machines"]
        }
        "mdns" | "bonjour" | "zeroconf" => &["lan", "cards", "mdns", "discover"],
        "baseline" | "checkpoint" => &["snapshot", "diff", "baseline"],
        "drift" | "compare" | "delta" => &["diff", "drift", "compare", "baseline"],
        "explain" | "unreachable" | "trace" | "troubleshoot" => {
            &["explain", "trace", "unreachable", "horizontal", "vertical", "koi"]
        }
        "certmesh" | "verified" | "trust" => &["verified", "trust", "certmesh", "koi", "lan"],
        "koi" => &["koi", "certmesh", "route", "explain", "verified"],
        "volume" | "sound" | "mute" | "unmute" | "speaker" | "speakers" | "mic" | "microphone"
        | "headset" | "headphones" => &["audio", "volume", "playback", "recording", "muted"],
        "wallpaper" | "theme" | "dark" | "light" | "color" | "accent" | "background"
        | "foreground" => &["appearance", "theme", "wallpaper", "background", "foreground", "color"],
        "clock" | "time" | "timezone" | "tz" | "ntp" | "sync" => {
            &["clock", "time", "timezone", "ntp", "sync"]
        }
        "clipboard" | "clip" | "copy" | "paste" | "mime" => {
            &["clipboard", "clip", "mime", "blob", "clear"]
        }
        "caps" | "capability" | "capabilities" | "namespace" | "namespaces" => {
            &["capabilities", "namespace", "monikers", "caps"]
        }
        "spectrum" | "fft" | "visualizer" | "visualiser" | "equalizer" | "eq" | "bands"
        | "bass" | "treble" | "beat" => {
            &["spectrum", "fft", "visualizer", "bands", "audio", "watch", "stream"]
        }
        "policy" | "policies" | "permission" | "permissions" | "acl" | "posture" | "ring"
        | "rings" | "privacy" => &["policy", "exposure", "ring", "trust", "capabilities"],
        "screenshot" | "capture" | "screen" | "monitor" | "monitors" | "display" | "displays"
        | "ambilight" | "motion" => &["display", "capture", "monitor", "monitors", "preview", "screen", "png"],
        "thumbnail" | "thumb" | "preview" => &["preview", "thumbnail", "display", "capture"],
        "suitable" | "recommend" | "recommendation" | "workload" | "placement" | "which" => {
            &["suitable", "recommend", "workload", "inference", "lan", "fleet"]
        }
        "inference" | "llm" => &["inference", "suitable", "recommend", "workload"],
        "transcode" | "encode" | "encoding" => &["encoding", "transcode", "suitable", "recommend", "workload"],
        "build" | "compile" => &["build", "compile", "suitable", "recommend", "workload"],
        _ => &[],
    }
}

fn tokenize(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in input
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .filter(|s| !s.is_empty())
    {
        let low = raw.to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "a" | "an" | "the" | "is" | "are" | "on" | "in" | "of" | "to" | "for" | "with"
                | "show" | "me" | "get" | "list" | "find" | "how" | "much" | "many" | "my" | "this"
        ) {
            continue;
        }
        for syn in expand_synonyms(&low) {
            out.push((*syn).to_owned());
        }
        out.push(low);
    }
    out
}

/// Cold, zero-hardware-I/O intent resolver (`s2 ask "<intent>"`).
pub fn resolve_ask(query: &str, adapter: &AdapterInfo) -> AskResponse {
    let q_tokens = tokenize(query);
    let elevated = adapter.elevation.is_privileged();

    let mut scored: Vec<(f64, &CatalogEntry)> = CATALOG
        .iter()
        .map(|entry| {
            let mut score = 0.0;
            for qt in &q_tokens {
                if entry.domain == qt {
                    score += 3.5;
                }
                for kw in entry.keywords {
                    if kw == qt {
                        score += 2.5;
                    } else if kw.starts_with(qt.as_str()) || qt.starts_with(*kw) {
                        score += 1.2;
                    }
                }
                if entry.intent.to_ascii_lowercase().contains(qt.as_str()) {
                    score += 1.0;
                }
            }
            (score, entry)
        })
        .collect();

    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    let max_score = scored.first().map_or(1.0, |(s, _)| (*s).max(1.0));
    let matches: Vec<AskMatch> = scored
        .into_iter()
        .filter(|(s, _)| *s > 0.0 || q_tokens.is_empty())
        .take(4)
        .enumerate()
        .map(|(idx, (s, entry))| {
            let norm = if q_tokens.is_empty() {
                1.0
            } else {
                ((s / max_score) * 100.0).round() / 100.0
            };
            let auth_status = if !entry.requires_elevation || elevated {
                "ok".to_owned()
            } else {
                "requires_elevation (use --dry-run to plan without elevation)".to_owned()
            };
            AskMatch {
                rank: idx + 1,
                score: norm,
                domain: entry.domain.to_owned(),
                intent: entry.intent.to_owned(),
                cli: entry.cli.to_owned(),
                web: entry.web.to_owned(),
                target: "this".to_owned(),
                auth_status,
                schema_cmd: format!("s2 describe {}", entry.domain),
            }
        })
        .collect();

    let final_matches = if matches.is_empty() {
        vec![AskMatch {
            rank: 1,
            score: 0.5,
            domain: "this".into(),
            intent: CATALOG[0].intent.into(),
            cli: CATALOG[0].cli.into(),
            web: CATALOG[0].web.into(),
            target: "this".into(),
            auth_status: "ok".into(),
            schema_cmd: "s2 describe".into(),
        }]
    } else {
        matches
    };

    AskResponse {
        query: query.to_owned(),
        cold_inert: true,
        target: "this".into(),
        matches: final_matches,
        tip: "Run `s2 describe <domain>` to inspect all queryable fields, enum values, and verbs before filtering.".into(),
    }
}
