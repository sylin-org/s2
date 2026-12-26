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
        "explain" | "unreachable" | "trace" | "troubleshoot" => &[
            "explain",
            "trace",
            "unreachable",
            "horizontal",
            "vertical",
            "koi",
        ],
        "certmesh" | "verified" | "trust" => &["verified", "trust", "certmesh", "koi", "lan"],
        "koi" => &["koi", "certmesh", "route", "explain", "verified"],
        "volume" | "sound" | "mute" | "unmute" | "speaker" | "speakers" | "mic" | "microphone"
        | "headset" | "headphones" => &["audio", "volume", "playback", "recording", "muted"],
        "wallpaper" | "theme" | "dark" | "light" | "color" | "accent" | "background"
        | "foreground" => &[
            "appearance",
            "theme",
            "wallpaper",
            "background",
            "foreground",
            "color",
        ],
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
        | "bass" | "treble" | "beat" => &[
            "spectrum",
            "fft",
            "visualizer",
            "bands",
            "audio",
            "watch",
            "stream",
        ],
        "policy" | "policies" | "permission" | "permissions" | "acl" | "posture" | "ring"
        | "rings" | "privacy" => &["policy", "exposure", "ring", "trust", "capabilities"],
        "screenshot" | "capture" | "screen" | "monitor" | "monitors" | "display" | "displays"
        | "ambilight" | "motion" => &[
            "display", "capture", "monitor", "monitors", "preview", "screen", "png",
        ],
        "thumbnail" | "thumb" | "preview" => &["preview", "thumbnail", "display", "capture"],
        "suitable" | "recommend" | "recommendation" | "workload" | "placement" | "which" => &[
            "suitable",
            "recommend",
            "workload",
            "inference",
            "lan",
            "fleet",
        ],
        "inference" | "llm" => &["inference", "suitable", "recommend", "workload"],
        "transcode" | "encode" | "encoding" => {
            &["encoding", "transcode", "suitable", "recommend", "workload"]
        }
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
            "a" | "an"
                | "the"
                | "is"
                | "are"
                | "on"
                | "in"
                | "of"
                | "to"
                | "for"
                | "with"
                | "show"
                | "me"
                | "get"
                | "list"
                | "find"
                | "how"
                | "much"
                | "many"
                | "my"
                | "this"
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

    // Intent recipes refine a catalog match, never introduce another resource.
    let has = |word: &str| q_tokens.iter().any(|t| t == word);
    let raw = query.to_ascii_lowercase();
    let recipe = |name: &str| -> Option<&str> {
        match name {
            "system.host" if raw.contains("diff") || raw.contains("drift") => {
                Some("diff baseline.json")
            }
            "system.host" if raw.contains("snapshot") => Some("snapshot baseline.json"),
            "system.host" if has("explain") => Some("explain <target>"),
            "system.host.card" if raw.contains("card") => Some("card"),
            "system.host.audit" if has("audit") && has("fleet") => Some("fleet/all doctor"),
            "system.peer.inventory" if has("suitable") => Some("fleet/all suitable inference"),
            "system.peer.inventory" if has("verified") && has("machines") => {
                Some("peer.inventory where trust=verified")
            }
            "system.peer.inventory" if has("machines") && !has("audit") => Some("peer.inventory"),
            "system.compute.memory.inventory" if has("vram") => {
                Some("system.compute.memory.inventory where medium=vram")
            }
            "system.capability.inventory" if has("policy") => {
                Some("capability.inventory select namespace,exposure")
            }
            "system.display.inventory" if has("monitor") => Some("display.inventory"),
            "system.display.capture" if has("capture") => Some("display.capture"),
            "system.console.screen" if has("tty") => Some("console.screen"),
            _ => None,
        }
    };
    let mut scored: Vec<_> = s2_spec::Catalog::nodes()
        .map(|entry| {
            let mut score = 0.0_f64;
            let summary = entry.summary.to_ascii_lowercase();
            for token in &q_tokens {
                if entry
                    .path
                    .split(['.', '/'])
                    .any(|name| name == token.trim_end_matches('s'))
                {
                    score += 3.5;
                }
                if summary.contains(token) {
                    score += 1.0;
                }
                if entry.schema.is_some_and(|schema| {
                    schema()
                        .columns
                        .iter()
                        .any(|c| c.path.contains(&token.as_str()))
                }) {
                    score += 2.5;
                }
            }
            (
                score
                    + if recipe(entry.path).is_some() {
                        100.0
                    } else {
                        0.0
                    },
                entry,
            )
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
            let auth_status = if entry.shape != s2_spec::catalog::Shape::Action || elevated {
                "ok".to_owned()
            } else {
                "requires_elevation (use --dry-run to plan without elevation)".to_owned()
            };
            let command = recipe(entry.path).map(str::to_owned).unwrap_or_else(|| {
                if entry.path.contains("/k.")
                    || matches!(
                        entry.shape,
                        s2_spec::catalog::Shape::Action | s2_spec::catalog::Shape::Control
                    )
                {
                    format!("describe {}", entry.path)
                } else if entry.shape == s2_spec::catalog::Shape::Stream {
                    format!("watch {}", entry.path)
                } else {
                    entry.path.into()
                }
            });
            AskMatch {
                rank: idx + 1,
                score: norm,
                domain: entry.path.to_owned(),
                intent: entry.summary.to_owned(),
                cli: format!("s2 {command}"),
                web: format!("GET /api/v1/s2?c={}", command.replace(' ', "%20")),
                target: "this".to_owned(),
                auth_status,
                schema_cmd: format!("s2 describe {}", entry.path),
            }
        })
        .collect();
    let final_matches = if matches.is_empty() {
        vec![AskMatch {
            rank: 1,
            score: 0.5,
            domain: "system.host".into(),
            intent: "Inspect this host".into(),
            cli: "s2 host".into(),
            web: "GET /api/v1/s2?c=host".into(),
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
