use crate::cmd::{CMD_TIMEOUT, run_cmd_capture};
use crate::storage::{GeomDisk, query_geom_disks, read_storage_volumes};
use s2_engine::S2Error;
use s2_spec::{
    BusFamily, DeviceClass, DeviceExport, DeviceRecord, PortForm, RawDeviceAtom, StorageVolume,
};
use std::collections::HashMap;

/// Raw PCI device block parsed from FreeBSD `pciconf -lv`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PciDeviceRaw {
    pub unit: String,
    pub pci_addr: String,
    pub class_hex: String,
    pub vendor_hex: String,
    pub device_hex: String,
    pub vendor_name: String,
    pub device_name: String,
    pub class_name: String,
    pub subclass_name: String,
}

/// Network interface link metadata parsed from FreeBSD `ifconfig -a`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IfconfigNic {
    pub name: String,
    pub parent: Option<String>,
    pub status: String,
    pub media: String,
    pub speed_mbps: Option<u64>,
    pub link_detail: Option<String>,
}

fn unquote_pciconf(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        trimmed[1..trimmed.len() - 1].to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn extract_kv_field(tokens: &str, key: &str) -> String {
    for tok in tokens.split_whitespace() {
        if let Some(val) = tok.strip_prefix(key).and_then(|s| s.strip_prefix('=')) {
            return val.to_owned();
        }
    }
    String::new()
}

/// Strips trailing unit index digits from a FreeBSD driver instance name
/// (e.g. `"vgapci0"` -> `"vgapci"`, `"re0"` -> `"re"`, `"iwm0"` -> `"iwm"`).
pub fn driver_service_from_unit(unit: &str) -> Option<String> {
    let trimmed = unit.trim();
    if trimmed.is_empty() {
        return None;
    }
    let base = trimmed.trim_end_matches(|c: char| c.is_ascii_digit());
    if base.is_empty() || base.eq_ignore_ascii_case("none") {
        return None;
    }
    Some(base.to_owned())
}

/// Parses FreeBSD `pciconf -lv` blocks into structured [`PciDeviceRaw`] entries.
pub fn parse_pciconf_lv(output: &str) -> Vec<PciDeviceRaw> {
    let mut devices = Vec::new();
    let mut current: Option<PciDeviceRaw> = None;

    for raw_line in output.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }
        let is_indented = raw_line.starts_with(' ') || raw_line.starts_with('\t');
        if !is_indented {
            if let Some(prev) = current.take() {
                devices.push(prev);
            }
            let Some((head, rest)) = raw_line.split_once(':') else {
                continue;
            };
            // Header format: `vgapci0@pci0:0:2:0:\tclass=0x030000 ...`
            // Note pci address itself contains colons (`pci0:0:2:0:`), so split on whitespace first!
            let _ = (head, rest);
            let mut header_parts = raw_line.split_whitespace();
            let Some(ident) = header_parts.next() else {
                continue;
            };
            let ident_clean = ident.trim_end_matches(':');
            let Some((unit, pci_addr)) = ident_clean.split_once('@') else {
                continue;
            };
            let kv_tail: String = header_parts.collect::<Vec<_>>().join(" ");
            current = Some(PciDeviceRaw {
                unit: unit.to_owned(),
                pci_addr: pci_addr.to_owned(),
                class_hex: extract_kv_field(&kv_tail, "class"),
                vendor_hex: extract_kv_field(&kv_tail, "vendor"),
                device_hex: extract_kv_field(&kv_tail, "device"),
                vendor_name: String::new(),
                device_name: String::new(),
                class_name: String::new(),
                subclass_name: String::new(),
            });
        } else if let Some(ref mut dev) = current
            && let Some((k, v)) = raw_line.trim().split_once('=')
        {
            let val = unquote_pciconf(v);
            match k.trim() {
                "vendor" => dev.vendor_name = val,
                "device" => dev.device_name = val,
                "class" => dev.class_name = val.to_ascii_lowercase(),
                "subclass" => dev.subclass_name = val,
                _ => {}
            }
        }
    }

    if let Some(last) = current {
        devices.push(last);
    }
    devices
}

/// Parses Ethernet/Wi-Fi link speed in Mbps from a FreeBSD `ifconfig` `media:` line.
pub fn parse_ifconfig_media_speed(media_line: &str) -> Option<u64> {
    let low = media_line.to_ascii_lowercase();
    if low.contains("100gbase") {
        Some(100_000)
    } else if low.contains("40gbase") {
        Some(40_000)
    } else if low.contains("25gbase") {
        Some(25_000)
    } else if low.contains("10gbase") {
        Some(10_000)
    } else if low.contains("5000base") || low.contains("5gbase") {
        Some(5_000)
    } else if low.contains("2500base") || low.contains("2.5gbase") {
        Some(2_500)
    } else if low.contains("1000base") {
        Some(1_000)
    } else if low.contains("100base") {
        Some(100)
    } else if low.contains("10base") {
        Some(10)
    } else {
        None
    }
}

/// Extracts concise parenthesized media mode (e.g. `1000baseT <full-duplex>`) from `media:` line.
fn extract_media_mode(media_val: &str) -> String {
    if let Some(start) = media_val.find('(')
        && let Some(end) = media_val.rfind(')')
        && end > start + 1
    {
        return media_val[start + 1..end].trim().to_owned();
    }
    media_val.trim().to_owned()
}

/// Parses FreeBSD `ifconfig -a` output into a map keyed by interface name (e.g. `"re0"`, `"wlan0"`).
pub fn parse_ifconfig_a(output: &str) -> HashMap<String, IfconfigNic> {
    let mut map = HashMap::new();
    let mut current_name: Option<String> = None;
    let mut cur_parent: Option<String> = None;
    let mut cur_status = String::new();
    let mut cur_media = String::new();

    let flush = |name: &mut Option<String>,
                 parent: &mut Option<String>,
                 status: &mut String,
                 media: &mut String,
                 out: &mut HashMap<String, IfconfigNic>| {
        if let Some(iface) = name.take() {
            let speed_mbps = parse_ifconfig_media_speed(media);
            let mode = extract_media_mode(media);
            let link_detail = match (mode.is_empty(), status.is_empty()) {
                (false, false) => Some(format!("{iface}: {mode} ({status})")),
                (false, true) => Some(format!("{iface}: {mode}")),
                (true, false) => Some(format!("{iface}: {status}")),
                (true, true) => None,
            };
            out.insert(
                iface.clone(),
                IfconfigNic {
                    name: iface,
                    parent: parent.take(),
                    status: status.clone(),
                    media: media.clone(),
                    speed_mbps,
                    link_detail,
                },
            );
        }
        *parent = None;
        status.clear();
        media.clear();
    };

    for raw_line in output.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }
        let is_indented = raw_line.starts_with(' ') || raw_line.starts_with('\t');
        if !is_indented {
            flush(
                &mut current_name,
                &mut cur_parent,
                &mut cur_status,
                &mut cur_media,
                &mut map,
            );
            if let Some((iface, _)) = raw_line.split_once(':') {
                let clean = iface.trim();
                if !clean.is_empty() && clean != "lo0" {
                    current_name = Some(clean.to_owned());
                }
            }
        } else if current_name.is_some() {
            let trimmed = raw_line.trim();
            if let Some(rest) = trimmed.strip_prefix("status:") {
                cur_status = rest.trim().to_owned();
            } else if let Some(rest) = trimmed.strip_prefix("media:") {
                cur_media = rest.trim().to_owned();
            } else if let Some(rest) = trimmed.strip_prefix("parent interface:") {
                let p = rest.trim();
                if !p.is_empty() {
                    cur_parent = Some(p.to_owned());
                }
            }
        }
    }
    flush(
        &mut current_name,
        &mut cur_parent,
        &mut cur_status,
        &mut cur_media,
        &mut map,
    );

    map
}

fn classify_pciconf_device(dev: &PciDeviceRaw) -> Option<DeviceClass> {
    let class = dev.class_name.as_str();
    let sub_low = dev.subclass_name.to_ascii_lowercase();

    match class {
        "display" => Some(DeviceClass::gpu),
        "network" => Some(DeviceClass::net),
        "multimedia" => Some(DeviceClass::audio),
        "mass storage" => Some(DeviceClass::storage),
        "serial bus" if sub_low.contains("usb") => Some(DeviceClass::usb),
        // Skip noisy host bridges, PCI bridges, LPC/ISA bridges, SMBus, memory controllers,
        // and benign unbound base-peripheral GMM devices (`none0`).
        "bridge" | "memory" | "base peripheral" | "signal processing" | "simple comms"
        | "encryption" | "serial bus" => None,
        _ => {
            // Fall back to PCI class hex if class_name was absent.
            let cleaned = dev
                .class_hex
                .trim()
                .trim_start_matches("0x")
                .trim_start_matches("0X");
            let val = u32::from_str_radix(cleaned, 16).ok()?;
            let base = (val >> 16) & 0xff;
            let sub = (val >> 8) & 0xff;
            match (base, sub) {
                (0x03, _) => Some(DeviceClass::gpu),
                (0x02, _) => Some(DeviceClass::net),
                (0x04, _) => Some(DeviceClass::audio),
                (0x01, _) => Some(DeviceClass::storage),
                (0x0c, 0x03) => Some(DeviceClass::usb),
                _ => None,
            }
        }
    }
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

fn port_form_for_bus(bus: BusFamily) -> PortForm {
    match bus {
        BusFamily::sata => PortForm::sata_bay,
        BusFamily::nvme => PortForm::m2,
        BusFamily::usb => PortForm::type_a,
        BusFamily::pci => PortForm::card_edge,
        BusFamily::virtual_bus => PortForm::software,
        _ => PortForm::unknown,
    }
}

/// Synthesizes S² [`DeviceRecord`] and cross-domain [`DeviceExport`] rows from
/// `pciconf -lv`, `ifconfig -a`, `geom disk list`, and mounted [`StorageVolume`]s.
pub fn build_devices(
    pci_devices: &[PciDeviceRaw],
    nics: &HashMap<String, IfconfigNic>,
    disks: &[GeomDisk],
    volumes: &[StorageVolume],
) -> (Vec<DeviceRecord>, Vec<DeviceExport>) {
    let mut records = Vec::new();
    let mut exports = Vec::new();
    let mut export_seq = 0usize;

    // Index wlan/child interfaces by parent PCI unit (e.g. `iwm0` -> `wlan0`).
    let mut nic_by_parent: HashMap<&str, &IfconfigNic> = HashMap::new();
    for nic in nics.values() {
        if let Some(ref p) = nic.parent {
            nic_by_parent.insert(p.as_str(), nic);
        }
    }

    for dev in pci_devices {
        let Some(class) = classify_pciconf_device(dev) else {
            continue;
        };
        let driver_service = driver_service_from_unit(&dev.unit);
        let present_driver = driver_service.is_some();

        let vendor = if !dev.vendor_name.is_empty() {
            dev.vendor_name.clone()
        } else if !dev.vendor_hex.is_empty() {
            dev.vendor_hex.clone()
        } else {
            "Unknown".to_owned()
        };
        let name = if !dev.device_name.is_empty() {
            dev.device_name.clone()
        } else if !dev.subclass_name.is_empty() {
            format!("{} {}", vendor, dev.subclass_name)
        } else {
            dev.unit.clone()
        };

        let (speed_mbps, max_mbps, link_detail) = if class == DeviceClass::net {
            if let Some(nic) = nics
                .get(&dev.unit)
                .or_else(|| nic_by_parent.get(dev.unit.as_str()).copied())
            {
                (nic.speed_mbps, nic.speed_mbps, nic.link_detail.clone())
            } else {
                (None, None, None)
            }
        } else {
            (None, None, None)
        };

        let id = slug_id("pci", &dev.pci_addr);
        let native_instance_id = format!("{}@{}", dev.unit, dev.pci_addr);

        records.push(DeviceRecord::from_atom(RawDeviceAtom {
            id,
            parent_id: None,
            name,
            class,
            vendor,
            bus_family: BusFamily::pci,
            port_form: PortForm::card_edge,
            present_driver,
            problem_code: 0,
            speed_mbps,
            max_mbps,
            link_detail,
            vram_mb: None,
            driver_service,
            driver_version: None,
            driver_date: None,
            export_target: None,
            native_instance_id,
        }));
    }

    // Emit physical GEOM disks (`disk-ada0`, `disk-nda0`, ...) and link storage exports.
    let fixed_disk_count = disks
        .iter()
        .filter(|d| d.bus != BusFamily::usb && d.bus != BusFamily::unknown)
        .count();

    for disk in disks {
        let dev_id = format!("disk-{}", disk.name.to_ascii_lowercase());
        let driver = driver_service_from_unit(&disk.name);
        let mut matched_vols: Vec<&StorageVolume> = volumes
            .iter()
            .filter(|v| {
                v.label.contains(&disk.descr)
                    || v.label.contains(&disk.name)
                    || (fixed_disk_count == 1
                        && v.mount == "/"
                        && disk.bus != BusFamily::usb
                        && disk.bus != BusFamily::unknown)
            })
            .collect();

        // Deduplicate matched volume IDs cleanly.
        matched_vols.sort_by(|a, b| a.id.cmp(&b.id));
        matched_vols.dedup_by(|a, b| a.id == b.id);

        let primary_export = matched_vols
            .iter()
            .find(|v| v.id == "root")
            .or_else(|| matched_vols.first())
            .map(|v| format!("storage/{}", v.id));

        for vol in &matched_vols {
            exports.push(DeviceExport {
                id: format!("export-{export_seq}"),
                device_id: dev_id.clone(),
                domain: "storage".to_owned(),
                target_id: vol.id.clone(),
            });
            export_seq += 1;
        }

        let vendor = disk
            .descr
            .split_whitespace()
            .next()
            .filter(|tok| {
                !tok.chars()
                    .all(|c| c.is_ascii_digit() || c == 'G' || c == 'B' || c == 'T')
            })
            .unwrap_or("Generic")
            .to_owned();

        records.push(DeviceRecord::from_atom(RawDeviceAtom {
            id: dev_id,
            parent_id: None,
            name: disk.descr.clone(),
            class: DeviceClass::storage,
            vendor,
            bus_family: disk.bus,
            port_form: port_form_for_bus(disk.bus),
            present_driver: true,
            problem_code: 0,
            speed_mbps: None,
            max_mbps: None,
            link_detail: None,
            vram_mb: None,
            driver_service: driver,
            driver_version: None,
            driver_date: None,
            export_target: primary_export,
            native_instance_id: format!("GEOM\\DISK\\{}", disk.name),
        }));
    }

    records.sort_by(|a, b| a.id.cmp(&b.id));
    (records, exports)
}

/// Reads live FreeBSD hardware topology from `pciconf -lv`, `ifconfig -a`, and `geom disk list`.
pub fn read_devices() -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
    let pci_out = run_cmd_capture("pciconf", &["-lv"], CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to execute `pciconf -lv`: {e}")))?;
    let pci = if pci_out.success || !pci_out.stdout.is_empty() {
        parse_pciconf_lv(&pci_out.stdout_string())
    } else {
        Vec::new()
    };

    let nics = run_cmd_capture("ifconfig", &["-a"], CMD_TIMEOUT)
        .ok()
        .filter(|o| o.success || !o.stdout.is_empty())
        .map(|o| parse_ifconfig_a(&o.stdout_string()))
        .unwrap_or_default();

    let disks = query_geom_disks();
    let volumes = read_storage_volumes().unwrap_or_default();

    Ok(build_devices(&pci, &nics, &disks, &volumes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::parse_geom_disk_list;
    use s2_spec::{BindingState, RawStorageVolumeAtom};

    const FREEBSD_PCICONF_FIXTURE: &str = "\
hostb0@pci0:0:0:0:\tclass=0x060000 rev=0x03 hdr=0x00 vendor=0x8086 device=0x31f0 subvendor=0x8086 subdevice=0x7270
    vendor     = 'Intel Corporation'
    device     = 'Gemini Lake Host Bridge'
    class      = bridge
    subclass   = HOST-PCI
none0@pci0:0:0:3:\tclass=0x088000 rev=0x03 hdr=0x00 vendor=0x8086 device=0x3190 subvendor=0x8086 subdevice=0x7270
    vendor     = 'Intel Corporation'
    device     = 'Celeron/Pentium Silver Processor Gaussian Mixture Model'
    class      = base peripheral
vgapci0@pci0:0:2:0:\tclass=0x030000 rev=0x03 hdr=0x00 vendor=0x8086 device=0x3184 subvendor=0x8086 subdevice=0x7270
    vendor     = 'Intel Corporation'
    device     = 'GeminiLake [UHD Graphics 605]'
    class      = display
    subclass   = VGA
hdac0@pci0:0:14:0:\tclass=0x040300 rev=0x03 hdr=0x00 vendor=0x8086 device=0x3198 subvendor=0x8086 subdevice=0x7270
    vendor     = 'Intel Corporation'
    device     = 'Celeron/Pentium Silver Processor High Definition Audio'
    class      = multimedia
    subclass   = HDA
ahci0@pci0:0:18:0:\tclass=0x010601 rev=0x03 hdr=0x00 vendor=0x8086 device=0x31e3 subvendor=0x8086 subdevice=0x7270
    vendor     = 'Intel Corporation'
    device     = 'Celeron/Pentium Silver Processor SATA Controller'
    class      = mass storage
    subclass   = SATA
xhci0@pci0:0:21:0:\tclass=0x0c0330 rev=0x03 hdr=0x00 vendor=0x8086 device=0x31a8 subvendor=0x8086 subdevice=0x7270
    vendor     = 'Intel Corporation'
    device     = 'Celeron/Pentium Silver Processor USB 3.0 xHCI Controller'
    class      = serial bus
    subclass   = USB
re0@pci0:1:0:0:\tclass=0x020000 rev=0x15 hdr=0x00 vendor=0x10ec device=0x8168 subvendor=0x10ec subdevice=0x0123
    vendor     = 'Realtek Semiconductor Co., Ltd.'
    device     = 'RTL8111/8168/8211/8411 PCI Express Gigabit Ethernet Controller'
    class      = network
    subclass   = ethernet
iwm0@pci0:2:0:0:\tclass=0x028000 rev=0x78 hdr=0x00 vendor=0x8086 device=0x24fb subvendor=0x8086 subdevice=0x2110
    vendor     = 'Intel Corporation'
    device     = 'Dual Band Wireless-AC 3168NGW [Stone Peak]'
    class      = network
";

    const FREEBSD_IFCONFIG_FIXTURE: &str = "\
re0: flags=1008843<UP,BROADCAST,RUNNING,SIMPLEX,MULTICAST,LOWER_UP> metric 0 mtu 1500
\toptions=8209b<RXCSUM,TXCSUM,VLAN_MTU,VLAN_HWTAGGING,VLAN_HWCSUM,WOL_MAGIC,LINKSTATE>
\tether 00:11:22:33:44:55
\tinet 192.0.2.50 netmask 0xffffff00 broadcast 192.0.2.255
\tmedia: Ethernet autoselect (1000baseT <full-duplex>)
\tstatus: active
lo0: flags=1008049<UP,LOOPBACK,RUNNING,MULTICAST,LOWER_UP> metric 0 mtu 16384
\tinet 127.0.0.1 netmask 0xff000000
";

    const FREEBSD_GEOM_FIXTURE: &str = "\
Geom name: ada0
Providers:
1. Name: ada0
   Mediasize: 64023257088 (60G)
   Sectorsize: 512
   Mode: r2w2e3
   descr: 64GB SATA Flash Drive
";

    #[test]
    fn parses_pciconf_ifconfig_geom_and_exports_storage_root() {
        let pci = parse_pciconf_lv(FREEBSD_PCICONF_FIXTURE);
        assert_eq!(pci.len(), 8);

        let nics = parse_ifconfig_a(FREEBSD_IFCONFIG_FIXTURE);
        assert_eq!(nics.get("re0").and_then(|n| n.speed_mbps), Some(1_000));

        let disks = parse_geom_disk_list(FREEBSD_GEOM_FIXTURE);
        let root_vol = StorageVolume::from_atom(RawStorageVolumeAtom {
            id: "root".to_owned(),
            mount: "/".to_owned(),
            label: "64GB SATA Flash Drive (zfs: 12 datasets)".to_owned(),
            filesystem: "zfs".to_owned(),
            bus: BusFamily::sata,
            removable: false,
            readonly: false,
            total_mb: 53_248,
            available_mb: 48_648,
        });

        let (devices, exports) = build_devices(&pci, &nics, &disks, &[root_vol]);
        // hostb0 (bridge) and none0 (base peripheral) skipped cleanly -> 6 PCI + 1 disk = 7
        assert_eq!(devices.len(), 7);
        assert!(
            !devices
                .iter()
                .any(|d| d.native_instance_id.starts_with("none0"))
        );
        assert!(
            !devices
                .iter()
                .any(|d| d.native_instance_id.starts_with("hostb0"))
        );

        let gpu = devices
            .iter()
            .find(|d| d.class == DeviceClass::gpu)
            .expect("gpu");
        assert_eq!(gpu.name, "GeminiLake [UHD Graphics 605]");
        assert_eq!(gpu.driver_service.as_deref(), Some("vgapci"));
        assert_eq!(gpu.binding, BindingState::bound);

        let nic = devices
            .iter()
            .find(|d| d.driver_service.as_deref() == Some("re"))
            .expect("re0 nic");
        assert_eq!(nic.bus.speed_mbps, Some(1_000));
        assert!(!nic.bus.bottlenecked);
        assert_eq!(
            nic.link_detail.as_deref(),
            Some("re0: 1000baseT <full-duplex> (active)")
        );

        let disk = devices
            .iter()
            .find(|d| d.id == "disk-ada0")
            .expect("disk-ada0");
        assert_eq!(disk.name, "64GB SATA Flash Drive");
        assert_eq!(disk.bus.family, BusFamily::sata);
        assert_eq!(disk.export_target.as_deref(), Some("storage/root"));

        assert_eq!(exports.len(), 1);
        assert_eq!(exports[0].device_id, "disk-ada0");
        assert_eq!(exports[0].domain, "storage");
        assert_eq!(exports[0].target_id, "root");
    }
}
