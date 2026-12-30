//! The endpoint and its *adjacent* port describe one link. A switch uplink
//! is a different link and may be shared by several unrelated endpoints.
use super::{read_trimmed, read_u64};
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PcieLinkInfo {
    pub speed_mbps: Option<u64>,
    pub max_mbps: Option<u64>,
    pub detail: Option<String>,
    pub bottlenecked: bool,
}

/// Nominal per-lane rates using the same convention as the other adapters.
pub fn parse_pcie_speed_token(raw: &str) -> Option<(&'static str, u64)> {
    match raw.split_whitespace().next()? {
        "2.5" => Some(("Gen1", 2_000)),
        "5" | "5.0" => Some(("Gen2", 4_000)),
        "8" | "8.0" => Some(("Gen3", 8_000)),
        "16" | "16.0" => Some(("Gen4", 16_000)),
        "32" | "32.0" => Some(("Gen5", 32_000)),
        "64" | "64.0" => Some(("Gen6", 64_000)),
        "128" | "128.0" => Some(("Gen7", 128_000)),
        _ => None,
    }
}

fn lanes(n: u64) -> Option<u64> {
    matches!(n, 1 | 2 | 4 | 8 | 12 | 16 | 32).then_some(n)
}

#[derive(Clone, Copy, Debug)]
struct Link {
    generation: &'static str,
    rate: u64,
    width: u64,
}

impl Link {
    fn parse(speed: Option<&str>, width: Option<&str>) -> Option<Self> {
        let (generation, rate) = parse_pcie_speed_token(speed?)?;
        Some(Self {
            generation,
            rate,
            width: lanes(width?.trim().parse().ok()?)?,
        })
    }

    fn read(dir: &Path, kind: &str) -> Option<Self> {
        Self::parse(
            read_trimmed(&dir.join(format!("{kind}_link_speed"))).as_deref(),
            read_trimmed(&dir.join(format!("{kind}_link_width"))).as_deref(),
        )
    }

    fn capacity(self) -> u64 {
        self.rate * self.width
    }

    fn label(self) -> String {
        format!("{} x{}", self.generation, self.width)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Activity {
    Fixed,
    Busy,
    Idle,
    Unknown,
}

fn activity(dir: &Path, utilization: Option<u8>) -> Activity {
    // Runtime "active" only means powered. It does not establish a workload.
    if read_trimmed(&dir.join("power/runtime_status")).as_deref() == Some("suspended") {
        return Activity::Idle;
    }
    match utilization
        .map(u64::from)
        .or_else(|| read_u64(&dir.join("gpu_busy_percent")))
    {
        Some(0) => Activity::Idle,
        Some(1..=100) => Activity::Busy,
        _ => Activity::Unknown,
    }
}

fn assess(
    current: Option<Link>,
    endpoint: Option<Link>,
    port: Option<Link>,
    wired: Option<u64>,
    activity: Activity,
) -> PcieLinkInfo {
    let Some(mut limit) = endpoint else {
        return PcieLinkInfo {
            speed_mbps: current.map(Link::capacity),
            detail: current.map(|c| format!("PCIe {} (capability unknown)", c.label())),
            ..Default::default()
        };
    };
    let mut evidence = Vec::new();
    if let Some(p) = port {
        evidence.push(format!("endpoint {}", limit.label()));
        evidence.push(format!("port {}", p.label()));
        if p.rate < limit.rate {
            limit.generation = p.generation;
            limit.rate = p.rate;
        }
        limit.width = limit.width.min(p.width);
    }
    if let Some(width) = wired {
        limit.width = limit.width.min(width);
        evidence.push(format!("firmware x{width}"));
    }
    let mut info = PcieLinkInfo {
        speed_mbps: current.map(Link::capacity),
        max_mbps: Some(limit.capacity()),
        ..Default::default()
    };
    let Some(c) = current else { return info };
    let mut detail = format!("PCIe {}", c.label());
    if c.width > limit.width || c.rate > limit.rate {
        // A hotplug or retrain can race separate sysfs reads.
        info.max_mbps = None;
        evidence.push("inconsistent capabilities".into());
    } else if c.capacity() < limit.capacity() {
        evidence.insert(0, format!("max {}", limit.label()));
        if activity == Activity::Fixed {
            info.bottlenecked = true;
        } else {
            // Neither LnkCap nor the trained width proves which lanes are
            // physically populated. A busy sample alone cannot resolve that.
            if c.width < limit.width && wired.is_none() {
                evidence.push("lane wiring unverified".into());
            }
            if port.is_none() {
                evidence.push("port capability unknown".into());
            }
            evidence.push(
                match activity {
                    Activity::Idle => "idle sample",
                    Activity::Unknown => "activity unknown",
                    Activity::Busy => "busy sample",
                    Activity::Fixed => unreachable!(),
                }
                .into(),
            );
            info.bottlenecked = activity == Activity::Busy
                && port.is_some()
                && (c.rate < limit.rate || (wired.is_some() && c.width < limit.width));
        }
    }
    if !evidence.is_empty() {
        detail.push_str(&format!(" ({})", evidence.join("; ")));
    }
    info.detail = Some(detail);
    info
}

/// Device-tree properties are big-endian cells. Never substitute the
/// negotiated lane count for firmware evidence.
fn wired_lanes(dir: &Path) -> Option<u64> {
    let cell = std::fs::read(dir.join("of_node/num-lanes")).ok()?;
    lanes(u32::from_be_bytes(cell.try_into().ok()?).into())
}

pub(super) fn observe(dir: &Path, accelerator: bool, utilization: Option<u8>) -> PcieLinkInfo {
    let current = Link::read(dir, "current");
    let endpoint = Link::read(dir, "max");
    if current.is_none() && endpoint.is_none() {
        return PcieLinkInfo::default();
    }
    let resolved = dir.canonicalize().ok();
    let port = resolved
        .as_deref()
        .and_then(Path::parent)
        .filter(|p| read_trimmed(&p.join("class")).is_some_and(|c| c.starts_with("0x0604")));
    let wired = wired_lanes(dir)
        .into_iter()
        .chain(port.and_then(wired_lanes))
        .min();
    let state = if accelerator {
        activity(dir, utilization)
    } else {
        Activity::Fixed
    };
    assess(
        current,
        endpoint,
        port.and_then(|p| Link::read(p, "max")),
        wired,
        state,
    )
}

pub fn parse_pcie_link_for_class(
    cur_speed: Option<&str>,
    max_speed: Option<&str>,
    cur_width: Option<&str>,
    max_width: Option<&str>,
    is_gpu: bool,
) -> PcieLinkInfo {
    assess(
        Link::parse(cur_speed, cur_width),
        Link::parse(max_speed, max_width),
        None,
        None,
        if is_gpu {
            Activity::Unknown
        } else {
            Activity::Fixed
        },
    )
}

pub fn parse_pcie_link(
    cur_speed: Option<&str>,
    max_speed: Option<&str>,
    cur_width: Option<&str>,
    max_width: Option<&str>,
) -> PcieLinkInfo {
    parse_pcie_link_for_class(cur_speed, max_speed, cur_width, max_width, false)
}

#[cfg(test)]
mod tests;
