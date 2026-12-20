use crate::memory::{NvidiaGpuInfo, normalize_pci_bus_id, query_nvidia_smi_gpus};
use crate::storage::{
    MountEntry, base_block_device_name, deduplicate_mounts, infer_block_bus_from_sysfs_path,
    parse_proc_mounts, resolve_slave_block_device, volume_id_from_mount,
};
use s2_engine::S2Error;
use s2_spec::{BusFamily, DeviceClass, DeviceExport, DeviceRecord, PortForm, RawDeviceAtom};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PcieLinkInfo {
    pub speed_mbps: Option<u64>,
    pub max_mbps: Option<u64>,
    pub detail: Option<String>,
}

/// Maps well-known PCI vendor hex IDs (`0x10de`, `0x1002`, etc.) to readable vendor names.
pub fn pci_vendor_name(vendor_hex: &str) -> String {
    let norm = vendor_hex
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X")
        .to_ascii_lowercase();
    match norm.as_str() {
        "10de" => "NVIDIA".to_owned(),
        "1002" | "1022" => "AMD".to_owned(),
        "8086" => "Intel".to_owned(),
        "10ec" => "Realtek".to_owned(),
        "144d" => "Samsung".to_owned(),
        "15b7" => "Western Digital".to_owned(),
        "1987" => "Phison".to_owned(),
        "1c5c" => "SK hynix".to_owned(),
        "1e0f" => "Kioxia".to_owned(),
        "2646" => "Kingston".to_owned(),
        "c0a9" => "Micron/Crucial".to_owned(),
        "14e4" => "Broadcom".to_owned(),
        "17cb" | "168c" => "Qualcomm".to_owned(),
        "14c3" => "MediaTek".to_owned(),
        "1af4" => "VirtIO".to_owned(),
        "15ad" => "VMware".to_owned(),
        "1b36" => "QEMU".to_owned(),
        "1043" => "ASUS".to_owned(),
        "1462" => "MSI".to_owned(),
        "1458" => "Gigabyte".to_owned(),
        "1969" => "Qualcomm Atheros".to_owned(),
        "15b3" => "Mellanox".to_owned(),
        "1b21" => "ASMedia".to_owned(),
        _ => vendor_hex.trim().to_owned(),
    }
}

/// Maps Linux PCI 24-bit `class` hex (e.g. `0x030000`) to S² `DeviceClass`.
pub fn classify_pci_class(class_hex: &str) -> DeviceClass {
    let cleaned = class_hex
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    let Ok(val) = u32::from_str_radix(cleaned, 16) else {
        return DeviceClass::other;
    };
    let base = (val >> 16) & 0xff;
    let sub = (val >> 8) & 0xff;
    match (base, sub) {
        (0x03, _) => DeviceClass::gpu,
        (0x01, _) => DeviceClass::storage,
        (0x02, _) => DeviceClass::net,
        (0x0c, 0x03) => DeviceClass::usb,
        (0x04, _) => DeviceClass::audio,
        (0x09, _) => DeviceClass::input,
        (0x06 | 0x05 | 0x08, _) => DeviceClass::system,
        _ => DeviceClass::other,
    }
}

/// Parses a Linux sysfs PCIe speed string (e.g. `"8.0 GT/s PCIe"` or `"16.0 GT/s PCIe"`).
/// Returns `(gen_label, per_lane_mbps)`.
pub fn parse_pcie_speed_token(raw: &str) -> Option<(&'static str, u64)> {
    let first = raw.split_whitespace().next()?;
    let gt_s: f64 = first.parse().ok()?;
    if !gt_s.is_finite() || gt_s <= 0.0 {
        return None;
    }
    if gt_s < 3.5 {
        Some(("Gen1", 2_000))
    } else if gt_s < 6.5 {
        Some(("Gen2", 4_000))
    } else if gt_s < 12.0 {
        Some(("Gen3", 8_000))
    } else if gt_s < 24.0 {
        Some(("Gen4", 16_000))
    } else if gt_s < 48.0 {
        Some(("Gen5", 32_000))
    } else {
        Some(("Gen6", 64_000))
    }
}

fn parse_pcie_width(raw: Option<&str>) -> Option<u64> {
    let w = raw?.trim().parse::<u64>().ok()?;
    if w == 0 || w >= 255 {
        None
    } else {
        Some(w)
    }
}

/// Parses PCIe sysfs `current_link_speed`, `max_link_speed`, `current_link_width`, `max_link_width`
/// into effective `speed_mbps`, `max_mbps`, and a human-readable link detail string.
///
/// When `is_gpu` is `true`, PCIe Gen-only downclocking at full lane width (ASPM/idle power saving)
/// is annotated as `(idle / max ...)` and NOT flagged as bottlenecked; narrower physical lane width
/// (`cur_width < max_width`) is still flagged as a genuine PCIe slot bottleneck.
pub fn parse_pcie_link_for_class(
    cur_speed: Option<&str>,
    max_speed: Option<&str>,
    cur_width: Option<&str>,
    max_width: Option<&str>,
    is_gpu: bool,
) -> PcieLinkInfo {
    let cur_parsed = cur_speed.and_then(parse_pcie_speed_token);
    let max_parsed = max_speed.and_then(parse_pcie_speed_token);
    let cur_w = parse_pcie_width(cur_width);
    let max_w = parse_pcie_width(max_width).or(cur_w);

    let raw_cur_mbps = match (cur_parsed, cur_w) {
        (Some((_, per_lane)), Some(w)) => Some(per_lane.saturating_mul(w)),
        _ => None,
    };
    let raw_max_mbps = match (max_parsed, max_w) {
        (Some((_, per_lane)), Some(w)) => {
            let max_val = per_lane.saturating_mul(w);
            Some(raw_cur_mbps.map_or(max_val, |cur| max_val.max(cur)))
        }
        _ => None,
    };

    match (cur_parsed, cur_w, max_parsed, max_w) {
        (Some((c_gen, c_lane)), Some(cw), Some((m_gen, m_lane)), Some(mw)) => {
            if cw < mw {
                // Physical lane width narrower than card capability -> genuine PCIe bottleneck.
                PcieLinkInfo {
                    speed_mbps: raw_cur_mbps,
                    max_mbps: raw_max_mbps,
                    detail: Some(format!("PCIe {c_gen} x{cw} (max {m_gen} x{mw})")),
                }
            } else if c_lane < m_lane {
                if is_gpu {
                    // GPUs dynamically downclock PCIe Gen at idle while keeping full lane width.
                    PcieLinkInfo {
                        speed_mbps: raw_max_mbps,
                        max_mbps: raw_max_mbps,
                        detail: Some(format!("PCIe {c_gen} x{cw} (idle / max {m_gen} x{mw})")),
                    }
                } else {
                    PcieLinkInfo {
                        speed_mbps: raw_cur_mbps,
                        max_mbps: raw_max_mbps,
                        detail: Some(format!("PCIe {c_gen} x{cw} (max {m_gen} x{mw})")),
                    }
                }
            } else {
                PcieLinkInfo {
                    speed_mbps: raw_cur_mbps,
                    max_mbps: raw_max_mbps,
                    detail: Some(format!("PCIe {c_gen} x{cw}")),
                }
            }
        }
        (Some((c_gen, _)), Some(cw), _, _) => PcieLinkInfo {
            speed_mbps: raw_cur_mbps,
            max_mbps: raw_max_mbps,
            detail: Some(format!("PCIe {c_gen} x{cw}")),
        },
        _ => PcieLinkInfo {
            speed_mbps: raw_cur_mbps,
            max_mbps: raw_max_mbps,
            detail: None,
        },
    }
}

/// Parses PCIe sysfs link speed & width for a non-GPU device.
pub fn parse_pcie_link(
    cur_speed: Option<&str>,
    max_speed: Option<&str>,
    cur_width: Option<&str>,
    max_width: Option<&str>,
) -> PcieLinkInfo {
    parse_pcie_link_for_class(cur_speed, max_speed, cur_width, max_width, false)
}

/// Parses USB sysfs `speed` (Mbps) and `version` (`bcdUSB`, e.g. `" 3.20"`) and flags USB 3.x links
/// downgraded to USB 2.0 (480 Mbps) or below.
pub fn parse_usb_link(
    speed_str: Option<&str>,
    version_str: Option<&str>,
) -> (Option<u64>, Option<u64>, Option<String>) {
    let cur_mbps = speed_str
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v.round() as u64);

    let ver = version_str
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0);

    let max_mbps = match (cur_mbps, ver) {
        (Some(cur), Some(v)) if v >= 3.10 => {
            if cur < 5_000 {
                Some(10_000)
            } else {
                Some(cur)
            }
        }
        (Some(cur), Some(v)) if v >= 3.00 => {
            if cur < 5_000 {
                Some(5_000)
            } else {
                Some(cur)
            }
        }
        (Some(cur), _) => Some(cur),
        (None, _) => None,
    };

    let detail = match (cur_mbps, max_mbps, ver) {
        (Some(cur), Some(max), Some(v)) if cur < max => {
            Some(format!("USB {v:.2} downgraded ({cur} / {max} Mbps)"))
        }
        (Some(cur), _, Some(v)) => Some(format!("USB {v:.2} ({cur} Mbps)")),
        (Some(cur), _, None) => Some(format!("USB ({cur} Mbps)")),
        _ => None,
    };

    (cur_mbps, max_mbps, detail)
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn read_u64(path: &Path) -> Option<u64> {
    read_trimmed(path).and_then(|s| s.parse::<u64>().ok())
}

fn read_driver_basename(dev_dir: &Path) -> Option<String> {
    let link = fs::read_link(dev_dir.join("driver")).ok()?;
    link.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

fn slug_id(prefix: &str, raw: &str) -> String {
    let mut s = String::with_capacity(prefix.len() + raw.len() + 1);
    s.push_str(prefix);
    s.push('-');
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            s.push(ch.to_ascii_lowercase());
        } else {
            s.push('-');
        }
    }
    s
}

/// Extracts the last PCI BDF address segment (e.g. `0000:01:00.0`) from a canonical sysfs path.
pub(crate) fn extract_last_pci_addr(sysfs_path: &str) -> Option<String> {
    let mut last = None;
    for seg in sysfs_path.split(['/', '\\']) {
        let bytes = seg.as_bytes();
        // Format: DDDD:BB:DD.F (12 chars, colons at 4 and 7, dot at 10)
        if bytes.len() == 12 && bytes[4] == b':' && bytes[7] == b':' && bytes[10] == b'.' {
            last = Some(seg.to_owned());
        }
    }
    last
}

/// Extracts the PCI domain:bus:device slot prefix before the `.function` suffix
/// (e.g. `0000:01:00.1` -> `Some("0000:01:00")`).
fn pci_slot_prefix(addr: &str) -> Option<&str> {
    addr.rsplit_once('.').map(|(slot, _func)| slot)
}

/// Extracts a USB device address segment (e.g. `1-2`, `2-1.3`) from a canonical sysfs path.
fn extract_usb_dev_addr(sysfs_path: &str) -> Option<String> {
    let mut last = None;
    for seg in sysfs_path.split(['/', '\\']) {
        if seg.contains(':') || seg.starts_with("usb") {
            continue;
        }
        if let Some((bus, port)) = seg.split_once('-')
            && !bus.is_empty()
            && bus.chars().all(|c| c.is_ascii_digit())
            && !port.is_empty()
            && port.chars().all(|c| c.is_ascii_digit() || c == '.')
        {
            last = Some(seg.to_owned());
        }
    }
    last
}

/// Parses a Linux PCI class hex string and determines if it's an uninteresting host/PCI bridge.
fn is_pci_bridge_or_smbus(class_hex: &str) -> bool {
    let cleaned = class_hex
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    let Ok(val) = u32::from_str_radix(cleaned, 16) else {
        return false;
    };
    let base = (val >> 16) & 0xff;
    let sub = (val >> 8) & 0xff;
    matches!(base, 0x05 | 0x06 | 0x08) || (base == 0x0c && sub == 0x05)
}

fn classify_usb_class(b_device_class: Option<&str>, product_lower: &str) -> DeviceClass {
    match b_device_class.map(str::trim) {
        Some("08") => DeviceClass::storage,
        Some("01") => DeviceClass::audio,
        Some("02") => DeviceClass::net,
        Some("03") => DeviceClass::input,
        Some("e0") => DeviceClass::bluetooth,
        _ => {
            if product_lower.contains("ssd")
                || product_lower.contains("nvme")
                || product_lower.contains("flash")
                || product_lower.contains("storage")
                || product_lower.contains("disk")
            {
                DeviceClass::storage
            } else if product_lower.contains("ethernet") || product_lower.contains("lan") {
                DeviceClass::net
            } else if product_lower.contains("audio")
                || product_lower.contains("dac")
                || product_lower.contains("headset")
                || product_lower.contains("mic")
            {
                DeviceClass::audio
            } else if product_lower.contains("bluetooth") {
                DeviceClass::bluetooth
            } else if product_lower.contains("keyboard") || product_lower.contains("mouse") {
                DeviceClass::input
            } else {
                DeviceClass::usb
            }
        }
    }
}

struct NetIfaceMeta {
    name: String,
    operstate: String,
    speed_mbps: Option<u64>,
}

fn scan_net_interfaces_by_pci(sys_root: &Path) -> HashMap<String, NetIfaceMeta> {
    let mut by_pci = HashMap::new();
    let net_dir = sys_root.join("class").join("net");
    let Ok(entries) = fs::read_dir(&net_dir) else {
        return by_pci;
    };
    for entry in entries.flatten() {
        let iface_name = entry.file_name().to_string_lossy().into_owned();
        if iface_name == "lo" {
            continue;
        }
        let path = entry.path();
        let operstate = read_trimmed(&path.join("operstate")).unwrap_or_else(|| "unknown".into());
        let speed_mbps = read_trimmed(&path.join("speed"))
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|&v| v > 0)
            .map(|v| v as u64);

        let dev_link = path.join("device");
        let pci_addr = fs::canonicalize(&dev_link)
            .ok()
            .and_then(|p| p.to_str().and_then(extract_last_pci_addr))
            .or_else(|| {
                fs::read_link(&dev_link)
                    .ok()
                    .and_then(|p| p.to_str().and_then(extract_last_pci_addr))
            });

        if let Some(addr) = pci_addr {
            by_pci.insert(
                addr,
                NetIfaceMeta {
                    name: iface_name,
                    operstate,
                    speed_mbps,
                },
            );
        }
    }
    by_pci
}

fn scan_drm_cards_by_pci(sys_root: &Path) -> HashMap<String, (usize, Option<u64>)> {
    let mut by_pci = HashMap::new();
    let drm_dir = sys_root.join("class").join("drm");
    let Ok(entries) = fs::read_dir(&drm_dir) else {
        return by_pci;
    };
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let name = fname.to_string_lossy();
        let Some(idx_str) = name.strip_prefix("card") else {
            continue;
        };
        if idx_str.is_empty() || !idx_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(card_idx) = idx_str.parse::<usize>() else {
            continue;
        };
        let dev_path = entry.path().join("device");
        let vram_mb = read_u64(&dev_path.join("mem_info_vram_total"))
            .or_else(|| read_u64(&dev_path.join("lmem_total_bytes")))
            .map(|b| b / (1024 * 1024));

        let pci_addr = fs::canonicalize(&dev_path)
            .ok()
            .and_then(|p| p.to_str().and_then(extract_last_pci_addr))
            .or_else(|| {
                fs::read_link(&dev_path)
                    .ok()
                    .and_then(|p| p.to_str().and_then(extract_last_pci_addr))
            });

        if let Some(addr) = pci_addr {
            by_pci.insert(addr, (card_idx, vram_mb));
        }
    }
    by_pci
}

/// Scans a sysfs root (`/sys` or test fixture) for PCI, USB, Net, and Block hardware topology.
pub fn scan_sysfs_devices(
    sys_root: &Path,
    mounts: &[MountEntry],
) -> (Vec<DeviceRecord>, Vec<DeviceExport>) {
    scan_sysfs_devices_with_nvidia(sys_root, mounts, &[])
}

/// Scans a sysfs root (`/sys` or test fixture) for PCI, USB, Net, and Block hardware topology,
/// enriching matching proprietary NVIDIA PCI GPUs with `nvidia-smi` friendly names & VRAM exports.
pub fn scan_sysfs_devices_with_nvidia(
    sys_root: &Path,
    mounts: &[MountEntry],
    nvidia_gpus: &[NvidiaGpuInfo],
) -> (Vec<DeviceRecord>, Vec<DeviceExport>) {
    let mut devices = Vec::new();
    let mut exports = Vec::new();
    let mut export_seq = 0usize;

    let net_by_pci = scan_net_interfaces_by_pci(sys_root);
    let drm_by_pci = scan_drm_cards_by_pci(sys_root);
    let nvidia_by_pci: HashMap<String, &NvidiaGpuInfo> = nvidia_gpus
        .iter()
        .map(|g| (normalize_pci_bus_id(&g.pci_bus_id), g))
        .collect();

    let mut pci_addr_to_id: HashMap<String, String> = HashMap::new();
    let mut usb_addr_to_id: HashMap<String, String> = HashMap::new();

    // 1. Scan /sys/bus/pci/devices/*
    let pci_root = sys_root.join("bus").join("pci").join("devices");
    if let Ok(entries) = fs::read_dir(&pci_root) {
        let mut sorted: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
        for entry in entries.flatten() {
            let addr = entry.file_name().to_string_lossy().into_owned();
            sorted.insert(addr, entry.path());
        }

        // Pre-identify PCI slots hosting GPUs so companion GPU HDMI audio functions (`.1`)
        // sharing the GPU's PCIe link aren't emitted as duplicate noisy bottlenecked audio entries.
        let mut gpu_slots: HashSet<String> = HashSet::new();
        for (addr, dev_dir) in &sorted {
            let class_hex = read_trimmed(&dev_dir.join("class")).unwrap_or_default();
            if classify_pci_class(&class_hex) == DeviceClass::gpu
                && let Some(slot) = pci_slot_prefix(addr)
            {
                gpu_slots.insert(slot.to_owned());
            }
        }

        for (addr, dev_dir) in sorted {
            let class_hex = read_trimmed(&dev_dir.join("class")).unwrap_or_default();
            let has_drm = drm_by_pci.contains_key(&addr) || dev_dir.join("drm").exists();
            let has_net = net_by_pci.contains_key(&addr) || dev_dir.join("net").exists();

            if is_pci_bridge_or_smbus(&class_hex) && !has_drm && !has_net {
                continue;
            }

            let class = classify_pci_class(&class_hex);
            // Skip companion GPU HDMI/DP audio function (e.g. `0000:01:00.1`) sharing a GPU slot.
            if class == DeviceClass::audio
                && addr.ends_with(".1")
                && pci_slot_prefix(&addr).is_some_and(|slot| gpu_slots.contains(slot))
            {
                continue;
            }

            let vendor_hex = read_trimmed(&dev_dir.join("vendor")).unwrap_or_default();
            let device_hex = read_trimmed(&dev_dir.join("device")).unwrap_or_default();
            let vendor = pci_vendor_name(&vendor_hex);
            let driver_service = read_driver_basename(&dev_dir);
            let present_driver = driver_service.is_some();

            let pcie_link = parse_pcie_link_for_class(
                read_trimmed(&dev_dir.join("current_link_speed")).as_deref(),
                read_trimmed(&dev_dir.join("max_link_speed")).as_deref(),
                read_trimmed(&dev_dir.join("current_link_width")).as_deref(),
                read_trimmed(&dev_dir.join("max_link_width")).as_deref(),
                class == DeviceClass::gpu,
            );

            let nv_gpu = nvidia_by_pci
                .get(&normalize_pci_bus_id(&addr))
                .or_else(|| {
                    if !addr.contains(':') && addr.contains('_') {
                        nvidia_by_pci.get(&normalize_pci_bus_id(&addr.replace('_', ":")))
                    } else {
                        None
                    }
                })
                .copied();

            // Detect DRM card index & VRAM either from /sys/class/drm map or local `drm/card*` subdir.
            let drm_info = drm_by_pci.get(&addr).copied().or_else(|| {
                let drm_sub = dev_dir.join("drm");
                let entries = fs::read_dir(&drm_sub).ok()?;
                for e in entries.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if let Some(idx) = n.strip_prefix("card").and_then(|s| s.parse::<usize>().ok()) {
                        let vram = read_u64(&dev_dir.join("mem_info_vram_total"))
                            .or_else(|| read_u64(&dev_dir.join("lmem_total_bytes")))
                            .map(|b| b / (1024 * 1024));
                        return Some((idx, vram));
                    }
                }
                None
            });

            // Detect net interface from /sys/class/net map or local `net/<iface>` subdir.
            let net_info = net_by_pci.get(&addr).map(|m| (m.name.clone(), m.operstate.clone(), m.speed_mbps)).or_else(|| {
                let net_sub = dev_dir.join("net");
                let entries = fs::read_dir(&net_sub).ok()?;
                for e in entries.flatten() {
                    let iface = e.file_name().to_string_lossy().into_owned();
                    if iface == "lo" {
                        continue;
                    }
                    let operstate = read_trimmed(&e.path().join("operstate"))
                        .unwrap_or_else(|| "unknown".into());
                    let speed = read_trimmed(&e.path().join("speed"))
                        .and_then(|s| s.parse::<i64>().ok())
                        .filter(|&v| v > 0)
                        .map(|v| v as u64);
                    return Some((iface, operstate, speed));
                }
                None
            });

            let class_lower = class_hex.to_ascii_lowercase();
            let is_nvme = class_lower.starts_with("0x0108")
                || driver_service.as_deref() == Some("nvme");
            let is_sata = class_lower.starts_with("0x0106")
                || driver_service.as_deref() == Some("ahci");

            let bus_family = if is_nvme {
                BusFamily::nvme
            } else if is_sata {
                BusFamily::sata
            } else {
                BusFamily::pci
            };
            let port_form = if is_nvme {
                PortForm::m2
            } else if is_sata {
                PortForm::sata_bay
            } else {
                PortForm::card_edge
            };

            let id = if let Some((card_idx, _)) = drm_info {
                format!("gpu-{card_idx}")
            } else if let Some(nv) = nv_gpu {
                format!("gpu-{}", nv.index)
            } else {
                slug_id("pci", &addr)
            };
            pci_addr_to_id.insert(addr.clone(), id.clone());

            let (vram_mb, export_target) = match drm_info {
                Some((card_idx, Some(mb))) if mb > 0 => {
                    let target = format!("vram-gpu-{card_idx}");
                    exports.push(DeviceExport {
                        id: format!("exp-{export_seq}"),
                        device_id: id.clone(),
                        domain: "memory".to_owned(),
                        target_id: target.clone(),
                    });
                    export_seq += 1;
                    (Some(mb), Some(format!("memory/{target}")))
                }
                _ => match nv_gpu {
                    Some(nv) if nv.total_mb > 0 => {
                        let pool_idx = drm_info.map(|(card_idx, _)| card_idx).unwrap_or(nv.index);
                        let target = format!("vram-gpu-{pool_idx}");
                        exports.push(DeviceExport {
                            id: format!("exp-{export_seq}"),
                            device_id: id.clone(),
                            domain: "memory".to_owned(),
                            target_id: target.clone(),
                        });
                        export_seq += 1;
                        (Some(nv.total_mb), Some(format!("memory/{target}")))
                    }
                    _ => (drm_info.and_then(|(_, v)| v), None),
                },
            };

            let (speed_mbps, max_mbps, link_detail) = match (&net_info, class) {
                (Some((iface, operstate, Some(nic_speed))), DeviceClass::net) => {
                    let detail = match &pcie_link.detail {
                        Some(pcie) => format!("{iface}: {operstate} ({nic_speed} Mbps) | {pcie}"),
                        None => format!("{iface}: {operstate} ({nic_speed} Mbps)"),
                    };
                    (Some(*nic_speed), None, Some(detail))
                }
                (Some((iface, operstate, None)), DeviceClass::net) => {
                    let detail = match &pcie_link.detail {
                        Some(pcie) => format!("{iface}: {operstate} | {pcie}"),
                        None => format!("{iface}: {operstate}"),
                    };
                    (pcie_link.speed_mbps, pcie_link.max_mbps, Some(detail))
                }
                _ => (pcie_link.speed_mbps, pcie_link.max_mbps, pcie_link.detail),
            };

            let product_name = read_trimmed(&dev_dir.join("product_name"));
            let name = match nv_gpu.map(|g| g.name.clone()).or(product_name) {
                Some(p) => p,
                None => {
                    let role = match class {
                        DeviceClass::gpu => "GPU",
                        DeviceClass::storage if is_nvme => "NVMe Controller",
                        DeviceClass::storage => "Storage Controller",
                        DeviceClass::net => "Network Controller",
                        DeviceClass::usb => "USB Host Controller",
                        DeviceClass::audio => "Audio Controller",
                        _ => "PCI Device",
                    };
                    if let Some((ref iface, _, _)) = net_info {
                        format!("{vendor} {role} ({iface})")
                    } else if !device_hex.is_empty() {
                        format!("{vendor} {role} ({device_hex})")
                    } else {
                        format!("{vendor} {role}")
                    }
                }
            };

            devices.push(DeviceRecord::from_atom(RawDeviceAtom {
                id,
                parent_id: None,
                name,
                class,
                vendor,
                bus_family,
                port_form,
                present_driver,
                problem_code: 0,
                speed_mbps,
                max_mbps,
                link_detail,
                vram_mb,
                driver_service,
                driver_version: None,
                driver_date: None,
                export_target,
                native_instance_id: format!("PCI/{addr} ({vendor_hex}:{device_hex})"),
            }));
        }
    }

    // 2. Scan /sys/bus/usb/devices/*
    let usb_root = sys_root.join("bus").join("usb").join("devices");
    if let Ok(entries) = fs::read_dir(&usb_root) {
        let mut sorted: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
        for entry in entries.flatten() {
            let addr = entry.file_name().to_string_lossy().into_owned();
            // Skip USB interfaces (`1-2:1.0`) and virtual root hubs (`usb1`)
            if addr.contains(':') || addr.starts_with("usb") {
                continue;
            }
            sorted.insert(addr, entry.path());
        }

        for (addr, dev_dir) in sorted {
            let vendor_id = read_trimmed(&dev_dir.join("idVendor")).unwrap_or_default();
            let product_id = read_trimmed(&dev_dir.join("idProduct")).unwrap_or_default();
            let product = read_trimmed(&dev_dir.join("product"));
            let manufacturer = read_trimmed(&dev_dir.join("manufacturer"));
            let speed_raw = read_trimmed(&dev_dir.join("speed"));
            let version_raw = read_trimmed(&dev_dir.join("version"));
            let b_device_class = read_trimmed(&dev_dir.join("bDeviceClass"));

            if vendor_id.is_empty() && product.is_none() && speed_raw.is_none() {
                continue;
            }

            let (speed_mbps, max_mbps, link_detail) =
                parse_usb_link(speed_raw.as_deref(), version_raw.as_deref());

            let name = product
                .clone()
                .unwrap_or_else(|| format!("USB Device {vendor_id}:{product_id}"));
            let name_lower = name.to_ascii_lowercase();
            let class = classify_usb_class(b_device_class.as_deref(), &name_lower);
            let port_form = if speed_mbps.unwrap_or(0) >= 10_000
                || name_lower.contains("usb-c")
                || name_lower.contains("type-c")
            {
                PortForm::type_c
            } else {
                PortForm::type_a
            };

            let parent_id = fs::canonicalize(&dev_dir)
                .ok()
                .and_then(|p| p.to_str().and_then(extract_last_pci_addr))
                .and_then(|pci_addr| pci_addr_to_id.get(&pci_addr).cloned());

            let id = slug_id("usb", &addr);
            usb_addr_to_id.insert(addr.clone(), id.clone());

            let driver_service = read_driver_basename(&dev_dir);

            devices.push(DeviceRecord::from_atom(RawDeviceAtom {
                id,
                parent_id,
                name,
                class,
                vendor: manufacturer.unwrap_or_else(|| {
                    if vendor_id.is_empty() {
                        "USB".to_owned()
                    } else {
                        format!("0x{vendor_id}")
                    }
                }),
                bus_family: BusFamily::usb,
                port_form,
                present_driver: true,
                problem_code: 0,
                speed_mbps,
                max_mbps,
                link_detail,
                vram_mb: None,
                driver_service,
                driver_version: None,
                driver_date: None,
                export_target: None,
                native_instance_id: format!("USB/{addr} ({vendor_id}:{product_id})"),
            }));
        }
    }

    // 3. Scan /sys/block/* and link to parent PCIe/USB controllers + mounted storage volumes
    let block_root = sys_root.join("block");
    if let Ok(entries) = fs::read_dir(&block_root) {
        let mut sorted: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("loop") || name.starts_with("ram") || name.starts_with("zram") {
                continue;
            }
            sorted.insert(name, entry.path());
        }

        // Pre-index deduplicated mounts by physical base block device name (resolving dm-*/md* slaves).
        let mut mounts_by_block: HashMap<String, Vec<String>> = HashMap::new();
        for dedup in deduplicate_mounts(mounts.to_vec()) {
            let m = dedup.entry;
            let resolved = if m.source.starts_with("/dev/") {
                fs::canonicalize(&m.source)
                    .ok()
                    .and_then(|p| p.to_str().map(str::to_owned))
                    .unwrap_or_else(|| m.source.clone())
            } else {
                m.source.clone()
            };
            if let Some(base) = base_block_device_name(&resolved) {
                let physical = resolve_slave_block_device(&block_root, &base);
                let vol_id = volume_id_from_mount(&m.mount_point);
                let list = mounts_by_block.entry(physical).or_default();
                if !list.contains(&vol_id) {
                    list.push(vol_id);
                }
            }
        }

        for (blk_name, blk_dir) in sorted {
            let canonical = fs::canonicalize(&blk_dir)
                .ok()
                .and_then(|p| p.to_str().map(str::to_owned));
            let bus_family = infer_block_bus_from_sysfs_path(&blk_name, canonical.as_deref());
            let port_form = match bus_family {
                BusFamily::nvme => PortForm::m2,
                BusFamily::sata => PortForm::sata_bay,
                BusFamily::usb => PortForm::type_a,
                BusFamily::virtual_bus => PortForm::software,
                _ => PortForm::unknown,
            };

            let parent_id = canonical.as_deref().and_then(|p| {
                if bus_family == BusFamily::usb {
                    extract_usb_dev_addr(p)
                        .and_then(|u| usb_addr_to_id.get(&u).cloned())
                        .or_else(|| {
                            extract_last_pci_addr(p).and_then(|pci| pci_addr_to_id.get(&pci).cloned())
                        })
                } else {
                    extract_last_pci_addr(p).and_then(|pci| pci_addr_to_id.get(&pci).cloned())
                }
            });

            let dev_id = slug_id("disk", &blk_name);
            let model = read_trimmed(&blk_dir.join("device").join("model"))
                .unwrap_or_else(|| format!("Block Device {blk_name}"));
            let vendor = read_trimmed(&blk_dir.join("device").join("vendor"))
                .unwrap_or_else(|| "Generic".to_owned());

            let mounted_vols = mounts_by_block.get(&blk_name).cloned().unwrap_or_default();
            let export_target = mounted_vols.first().map(|v| format!("storage/{v}"));
            for vol_id in mounted_vols {
                exports.push(DeviceExport {
                    id: format!("exp-{export_seq}"),
                    device_id: dev_id.clone(),
                    domain: "storage".to_owned(),
                    target_id: vol_id,
                });
                export_seq += 1;
            }

            let driver_service = read_driver_basename(&blk_dir.join("device"));

            devices.push(DeviceRecord::from_atom(RawDeviceAtom {
                id: dev_id,
                parent_id,
                name: model,
                class: DeviceClass::storage,
                vendor,
                bus_family,
                port_form,
                present_driver: true,
                problem_code: 0,
                speed_mbps: None,
                max_mbps: None,
                link_detail: None,
                vram_mb: None,
                driver_service,
                driver_version: None,
                driver_date: None,
                export_target,
                native_instance_id: format!("BLOCK/{blk_name}"),
            }));
        }
    }

    (devices, exports)
}

/// Reads live Linux hardware topology from `/sys` correlated with `/proc/mounts`
/// and cold-gated NVIDIA `nvidia-smi` enrichment.
pub fn read_devices() -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
    let mounts = fs::read_to_string("/proc/mounts")
        .map(|s| parse_proc_mounts(&s))
        .unwrap_or_default();
    let sys_root = Path::new("/sys");
    let nvidia_gpus = query_nvidia_smi_gpus(sys_root);
    Ok(scan_sysfs_devices_with_nvidia(
        sys_root,
        &mounts,
        &nvidia_gpus,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_pcie_link_speed_and_width_bottleneck() {
        // Gen3 x4 running on a Gen4 x4 capable device -> bottlenecked!
        let degraded = parse_pcie_link(
            Some("8.0 GT/s PCIe"),
            Some("16.0 GT/s PCIe"),
            Some("4"),
            Some("4"),
        );
        assert_eq!(degraded.speed_mbps, Some(32_000));
        assert_eq!(degraded.max_mbps, Some(64_000));
        assert_eq!(
            degraded.detail.as_deref(),
            Some("PCIe Gen3 x4 (max Gen4 x4)")
        );

        let rec = DeviceRecord::from_atom(RawDeviceAtom {
            id: "pci-0000-01-00-0".into(),
            parent_id: None,
            name: "Samsung NVMe Controller".into(),
            class: DeviceClass::storage,
            vendor: "Samsung".into(),
            bus_family: BusFamily::nvme,
            port_form: PortForm::m2,
            present_driver: true,
            problem_code: 0,
            speed_mbps: degraded.speed_mbps,
            max_mbps: degraded.max_mbps,
            link_detail: degraded.detail,
            vram_mb: None,
            driver_service: Some("nvme".into()),
            driver_version: None,
            driver_date: None,
            export_target: None,
            native_instance_id: "PCI/0000:01:00.0".into(),
        });
        assert!(rec.bus.bottlenecked);

        // Full speed Gen4 x16 -> NOT bottlenecked
        let full = parse_pcie_link(
            Some("16.0 GT/s PCIe"),
            Some("16.0 GT/s PCIe"),
            Some("16"),
            Some("16"),
        );
        assert_eq!(full.speed_mbps, Some(256_000));
        assert_eq!(full.max_mbps, Some(256_000));
        assert_eq!(full.detail.as_deref(), Some("PCIe Gen4 x16"));
    }

    #[test]
    fn detects_usb3_downgraded_to_480_bottleneck() {
        let (cur, max, detail) = parse_usb_link(Some("480"), Some(" 3.20"));
        assert_eq!(cur, Some(480));
        assert_eq!(max, Some(10_000));
        assert!(detail.as_deref().unwrap_or("").contains("downgraded"));

        let rec = DeviceRecord::from_atom(RawDeviceAtom {
            id: "usb-1-2".into(),
            parent_id: None,
            name: "Portable NVMe USB-C SSD".into(),
            class: DeviceClass::storage,
            vendor: "Realtek".into(),
            bus_family: BusFamily::usb,
            port_form: PortForm::type_c,
            present_driver: true,
            problem_code: 0,
            speed_mbps: cur,
            max_mbps: max,
            link_detail: detail,
            vram_mb: None,
            driver_service: None,
            driver_version: None,
            driver_date: None,
            export_target: None,
            native_instance_id: "USB/1-2".into(),
        });
        assert!(rec.bus.bottlenecked);

        // Native USB 3.2 running at 10000 Mbps -> not bottlenecked
        let (cur_ok, max_ok, _) = parse_usb_link(Some("10000"), Some(" 3.20"));
        assert_eq!(cur_ok, Some(10_000));
        assert_eq!(max_ok, Some(10_000));
    }

    #[test]
    fn scans_sysfs_fixture_with_gpu_usb_and_block_exports() {
        let root = std::env::temp_dir().join(format!(
            "s2-linux-sysfs-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);

        // PCI GPU with DRM card0 and 16 GiB VRAM (use Windows-safe dir name in temp fixture)
        let gpu_dir = root.join("bus/pci/devices/0000_03_00.0");
        fs::create_dir_all(gpu_dir.join("drm/card0")).expect("mkdir gpu");
        fs::write(gpu_dir.join("vendor"), "0x1002\n").expect("write");
        fs::write(gpu_dir.join("device"), "0x744c\n").expect("write");
        fs::write(gpu_dir.join("class"), "0x030000\n").expect("write");
        fs::write(gpu_dir.join("current_link_speed"), "8.0 GT/s PCIe\n").expect("write");
        fs::write(gpu_dir.join("max_link_speed"), "16.0 GT/s PCIe\n").expect("write");
        fs::write(gpu_dir.join("current_link_width"), "16\n").expect("write");
        fs::write(gpu_dir.join("max_link_width"), "16\n").expect("write");
        fs::write(gpu_dir.join("mem_info_vram_total"), "17179869184\n").expect("write");

        // USB 3.20 SSD bottlenecked at 480 Mbps
        let usb_dir = root.join("bus/usb/devices/1-4");
        fs::create_dir_all(&usb_dir).expect("mkdir usb");
        fs::write(usb_dir.join("idVendor"), "0bda\n").expect("write");
        fs::write(usb_dir.join("idProduct"), "9210\n").expect("write");
        fs::write(usb_dir.join("product"), "USB-C NVMe Enclosure\n").expect("write");
        fs::write(usb_dir.join("manufacturer"), "Realtek\n").expect("write");
        fs::write(usb_dir.join("speed"), "480\n").expect("write");
        fs::write(usb_dir.join("version"), " 3.20\n").expect("write");
        fs::write(usb_dir.join("bDeviceClass"), "08\n").expect("write");

        // NVMe block device mounted at /
        let blk_dir = root.join("block/nvme0n1/device");
        fs::create_dir_all(&blk_dir).expect("mkdir blk");
        fs::write(blk_dir.join("model"), "Samsung SSD 990 PRO 2TB\n").expect("write");
        fs::write(blk_dir.join("vendor"), "Samsung\n").expect("write");

        let mounts = vec![MountEntry {
            source: "/dev/nvme0n1p2".into(),
            mount_point: "/".into(),
            fs_type: "btrfs".into(),
            options: "rw,noatime".into(),
        }];

        let (devs, exports) = scan_sysfs_devices(&root, &mounts);
        let _ = fs::remove_dir_all(&root);

        let gpu = devs.iter().find(|d| d.id == "gpu-0").expect("gpu-0");
        assert_eq!(gpu.class, DeviceClass::gpu);
        assert_eq!(gpu.vendor, "AMD");
        assert_eq!(gpu.vram_mb, Some(16_384));
        // Gen3 x16 on a Gen4 x16 GPU is idle ASPM Gen-downclocking, NOT a slot bottleneck.
        assert!(!gpu.bus.bottlenecked);
        assert_eq!(
            gpu.link_detail.as_deref(),
            Some("PCIe Gen3 x16 (idle / max Gen4 x16)")
        );
        assert_eq!(gpu.export_target.as_deref(), Some("memory/vram-gpu-0"));

        let usb = devs.iter().find(|d| d.id == "usb-1-4").expect("usb-1-4");
        assert_eq!(usb.class, DeviceClass::storage);
        assert!(usb.bus.bottlenecked);

        let disk = devs
            .iter()
            .find(|d| d.id == "disk-nvme0n1")
            .expect("disk-nvme0n1");
        assert_eq!(disk.export_target.as_deref(), Some("storage/root"));

        assert!(exports.iter().any(|e| {
            e.device_id == "gpu-0" && e.domain == "memory" && e.target_id == "vram-gpu-0"
        }));
        assert!(exports.iter().any(|e| {
            e.device_id == "disk-nvme0n1" && e.domain == "storage" && e.target_id == "root"
        }));

        // Verify Linux PCI BDF and USB topology path extractors with real colon syntax
        assert_eq!(
            extract_last_pci_addr("/sys/devices/pci0000:00/0000:00:01.1/0000:03:00.0/drm/card0")
                .as_deref(),
            Some("0000:03:00.0")
        );
        assert_eq!(
            extract_usb_dev_addr("/sys/devices/pci0000:00/0000:00:14.0/usb2/2-1.3/2-1.3:1.0/block/sdb")
                .as_deref(),
            Some("2-1.3")
        );
    }

    #[test]
    fn enriches_nvidia_gpu_flags_width_bottleneck_and_skips_companion_hdmi_audio() {
        let root = std::env::temp_dir().join(format!(
            "s2-linux-nvidia-sysfs-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);

        // NVIDIA RTX 3050 at slot 01:00.0: proprietary driver has no mem_info_vram_total,
        // and runs at Gen1 x8 on a Gen4 x16 card (genuine x8 vs x16 lane-width bottleneck).
        let gpu_dir = root.join("bus/pci/devices/0000_01_00.0");
        fs::create_dir_all(gpu_dir.join("drm/card0")).expect("mkdir nv gpu");
        fs::write(gpu_dir.join("vendor"), "0x10de\n").expect("write");
        fs::write(gpu_dir.join("device"), "0x2507\n").expect("write");
        fs::write(gpu_dir.join("class"), "0x030000\n").expect("write");
        fs::write(gpu_dir.join("current_link_speed"), "2.5 GT/s PCIe\n").expect("write");
        fs::write(gpu_dir.join("max_link_speed"), "16.0 GT/s PCIe\n").expect("write");
        fs::write(gpu_dir.join("current_link_width"), "8\n").expect("write");
        fs::write(gpu_dir.join("max_link_width"), "16\n").expect("write");

        // Companion GPU HDMI audio function 01:00.1 sharing the GPU slot -> should be skipped!
        let hdmi_audio_dir = root.join("bus/pci/devices/0000_01_00.1");
        fs::create_dir_all(&hdmi_audio_dir).expect("mkdir hdmi audio");
        fs::write(hdmi_audio_dir.join("vendor"), "0x10de\n").expect("write");
        fs::write(hdmi_audio_dir.join("device"), "0x228e\n").expect("write");
        fs::write(hdmi_audio_dir.join("class"), "0x040300\n").expect("write");
        fs::write(hdmi_audio_dir.join("current_link_speed"), "2.5 GT/s PCIe\n").expect("write");
        fs::write(hdmi_audio_dir.join("max_link_speed"), "16.0 GT/s PCIe\n").expect("write");
        fs::write(hdmi_audio_dir.join("current_link_width"), "8\n").expect("write");
        fs::write(hdmi_audio_dir.join("max_link_width"), "16\n").expect("write");

        // Standalone onboard Intel HDA audio at 00:1f.3 -> should be preserved!
        let onboard_audio_dir = root.join("bus/pci/devices/0000_00_1f.3");
        fs::create_dir_all(&onboard_audio_dir).expect("mkdir onboard audio");
        fs::write(onboard_audio_dir.join("vendor"), "0x8086\n").expect("write");
        fs::write(onboard_audio_dir.join("device"), "0x7ad0\n").expect("write");
        fs::write(onboard_audio_dir.join("class"), "0x040300\n").expect("write");

        let nv_gpus = crate::memory::parse_nvidia_smi_csv(
            "NVIDIA GeForce RTX 3050, 8192, 4325, 3569, 00000000:01:00.0\n",
        );
        let (devs, exports) = scan_sysfs_devices_with_nvidia(&root, &[], &nv_gpus);
        let _ = fs::remove_dir_all(&root);

        let gpu = devs.iter().find(|d| d.id == "gpu-0").expect("gpu-0");
        assert_eq!(gpu.name, "NVIDIA GeForce RTX 3050");
        assert_eq!(gpu.vendor, "NVIDIA");
        assert_eq!(gpu.vram_mb, Some(8_192));
        assert_eq!(gpu.export_target.as_deref(), Some("memory/vram-gpu-0"));
        // Real lane-width bottleneck (x8 < x16) IS flagged on gpu-0.
        assert!(gpu.bus.bottlenecked);
        assert_eq!(
            gpu.link_detail.as_deref(),
            Some("PCIe Gen1 x8 (max Gen4 x16)")
        );
        assert!(exports.iter().any(|e| {
            e.device_id == "gpu-0" && e.domain == "memory" && e.target_id == "vram-gpu-0"
        }));

        // Companion GPU HDMI audio function 01:00.1 is suppressed (no duplicate bottleneck noise).
        assert!(!devs.iter().any(|d| d.id.contains("01-00-1")));

        // Standalone motherboard audio controller is still present.
        assert!(devs.iter().any(|d| d.id == "pci-0000-00-1f-3"));

        // Verify pure helper: GPU at idle Gen1 x16 (max Gen4 x16) is NOT bottlenecked.
        let idle_gpu_link = parse_pcie_link_for_class(
            Some("2.5 GT/s PCIe"),
            Some("16.0 GT/s PCIe"),
            Some("16"),
            Some("16"),
            true,
        );
        assert_eq!(idle_gpu_link.speed_mbps, idle_gpu_link.max_mbps);
        assert_eq!(
            idle_gpu_link.detail.as_deref(),
            Some("PCIe Gen1 x16 (idle / max Gen4 x16)")
        );
    }
}
