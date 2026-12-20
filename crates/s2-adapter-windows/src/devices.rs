use crate::memory::enumerate_dxgi_gpus;
use crate::win32_util::{OwnedDevInfo, from_wide_slice};
use s2_engine::S2Error;
use s2_spec::{
    BusFamily, DeviceClass, DeviceExport, DeviceRecord, PortForm, RawDeviceAtom,
};
use std::collections::{HashMap, HashSet};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_DEVNODE_STATUS_FLAGS, CM_Get_DevNode_Status, CM_PROB, CR_SUCCESS, DIGCF_ALLCLASSES,
    DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA, SPDRP_CLASS, SPDRP_DEVICEDESC,
    SPDRP_ENUMERATOR_NAME, SPDRP_FRIENDLYNAME, SPDRP_MFG, SPDRP_SERVICE,
    SETUP_DI_REGISTRY_PROPERTY, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceRegistryPropertyW,
};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};

const MAX_NON_GPU_DEVICES: usize = 60;

/// Counts present physical PCI Display-class PnP devnodes keyed by `VEN_XXXX&DEV_YYYY`.
/// Used to suppress phantom WDDM Indirect Display (e.g. DisplayLink) DXGI mirror adapters
/// while preserving every real physical GPU on multi-GPU hosts.
pub(crate) fn count_present_pci_display_adapters() -> HashMap<String, usize> {
    const GUID_DEVCLASS_DISPLAY: windows::core::GUID =
        windows::core::GUID::from_u128(0x4d36e968_e325_11ce_bfc1_08002be10318);

    let mut counts: HashMap<String, usize> = HashMap::new();
    let dev_info = match unsafe {
        SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_DISPLAY), None, None, DIGCF_PRESENT)
    } {
        Ok(h) if !h.is_invalid() => OwnedDevInfo(h),
        _ => return counts,
    };

    let mut seen_instances: HashSet<String> = HashSet::new();
    let mut index: u32 = 0;
    loop {
        let mut dev_data = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        if unsafe { SetupDiEnumDeviceInfo(dev_info.raw(), index, &mut dev_data) }.is_err() {
            break;
        }
        index += 1;

        let Some(instance_id) = read_instance_id(dev_info.raw(), &dev_data) else {
            continue;
        };
        let inst_upper = instance_id.to_ascii_uppercase();
        if !inst_upper.starts_with("PCI\\") || !seen_instances.insert(inst_upper.clone()) {
            continue;
        }
        if let Some(key) = extract_pci_ven_dev(&inst_upper) {
            *counts.entry(key).or_insert(0) += 1;
        }
    }

    counts
}

fn extract_pci_ven_dev(instance_upper: &str) -> Option<String> {
    let ven_pos = instance_upper.find("VEN_")?;
    let rest = &instance_upper[ven_pos..];
    if rest.len() >= 17 && rest[8..].starts_with("&DEV_") {
        Some(rest[..17].to_owned())
    } else {
        None
    }
}

pub fn collect_devices() -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
    let mut gpu_atoms: Vec<RawDeviceAtom> = Vec::new();
    let mut gpu_match_keys: Vec<(String, String)> = Vec::new();
    let mut exports: Vec<DeviceExport> = Vec::new();

    // 1. DXGI Hardware GPUs + companion memory exports
    for gpu in enumerate_dxgi_gpus() {
        let dev_id = format!("gpu-{}", gpu.index);
        let target_pool = if gpu.dedicated_vram_mb > 0 {
            format!("vram-gpu-{}", gpu.index)
        } else {
            format!("shared-gpu-{}", gpu.index)
        };
        let export_target = format!("memory/{target_pool}");
        let pci_key = format!("VEN_{:04X}&DEV_{:04X}", gpu.vendor_id, gpu.device_id);
        gpu_match_keys.push((pci_key, gpu.name.to_ascii_lowercase()));

        gpu_atoms.push(RawDeviceAtom {
            id: dev_id.clone(),
            name: gpu.name.clone(),
            class: DeviceClass::gpu,
            vendor: gpu.vendor,
            bus_family: BusFamily::pci,
            port_form: PortForm::card_edge,
            present_driver: true,
            problem_code: 0,
            speed_mbps: None,
            max_mbps: None,
            vram_mb: Some(gpu.dedicated_vram_mb),
            driver_service: None,
            export_target: Some(export_target),
            native_instance_id: format!("PCI\\VEN_{:04X}&DEV_{:04X}", gpu.vendor_id, gpu.device_id),
        });

        exports.push(DeviceExport {
            id: format!("exp-gpu-{}", gpu.index),
            device_id: dev_id,
            domain: "memory".into(),
            target_id: target_pool,
        });
    }

    // 2. NIC link speeds from IP Helper (GetIfTable2)
    let nic_speeds = collect_nic_link_speeds();

    // 3. Present PnP hardware devices via SetupAPI + CfgMgr32
    let pnp_atoms = enumerate_pnp_devices(&mut gpu_atoms, &gpu_match_keys, &nic_speeds);

    let mut records: Vec<DeviceRecord> = Vec::with_capacity(gpu_atoms.len() + pnp_atoms.len());
    for atom in gpu_atoms {
        records.push(DeviceRecord::from_atom(atom));
    }
    for atom in pnp_atoms {
        records.push(DeviceRecord::from_atom(atom));
    }

    Ok((records, exports))
}

fn collect_nic_link_speeds() -> HashMap<String, u64> {
    let mut map = HashMap::new();
    let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    let status = unsafe { GetIfTable2(&mut table_ptr) };
    if status.is_err() || table_ptr.is_null() {
        return map;
    }

    let count = unsafe { (*table_ptr).NumEntries as usize };
    let rows_ptr = unsafe { std::ptr::addr_of!((*table_ptr).Table).cast::<windows::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2>() };
    let rows = unsafe { std::slice::from_raw_parts(rows_ptr, count) };

    for row in rows {
        let desc = from_wide_slice(&row.Description).trim().to_ascii_lowercase();
        if desc.is_empty() {
            continue;
        }
        let tx = row.TransmitLinkSpeed;
        let rx = row.ReceiveLinkSpeed;
        let bps = if tx > 0 && tx != u64::MAX {
            tx
        } else if rx > 0 && rx != u64::MAX {
            rx
        } else {
            0
        };
        let mbps = bps / 1_000_000;
        if mbps > 0 {
            map.entry(desc)
                .and_modify(|e: &mut u64| *e = (*e).max(mbps))
                .or_insert(mbps);
        }
    }

    unsafe {
        FreeMibTable(table_ptr.cast());
    }
    map
}

fn enumerate_pnp_devices(
    gpu_atoms: &mut [RawDeviceAtom],
    gpu_match_keys: &[(String, String)],
    nic_speeds: &HashMap<String, u64>,
) -> Vec<RawDeviceAtom> {
    let dev_info = match unsafe {
        SetupDiGetClassDevsW(None, None, None, DIGCF_PRESENT | DIGCF_ALLCLASSES)
    } {
        Ok(h) if !h.is_invalid() => OwnedDevInfo(h),
        _ => return Vec::new(),
    };

    let mut degraded_candidates: Vec<RawDeviceAtom> = Vec::new();
    let mut normal_candidates: Vec<(u8, RawDeviceAtom)> = Vec::new();
    let mut seen_instances: HashSet<String> = HashSet::new();
    let mut seen_name_counts: HashMap<(String, String), usize> = HashMap::new();
    let mut class_counters: HashMap<&'static str, usize> = HashMap::new();
    let mut gpu_matched: Vec<bool> = vec![false; gpu_atoms.len()];

    let mut index: u32 = 0;
    loop {
        let mut dev_data = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        let ok = unsafe { SetupDiEnumDeviceInfo(dev_info.raw(), index, &mut dev_data) };
        if ok.is_err() {
            break;
        }
        index += 1;

        let problem_code = query_problem_code(dev_data.DevInst);
        let setup_class = read_dev_prop_string(dev_info.raw(), &dev_data, SPDRP_CLASS)
            .unwrap_or_default();

        if problem_code == 0 && !is_interesting_setup_class(&setup_class) {
            continue;
        }

        let instance_id = read_instance_id(dev_info.raw(), &dev_data).unwrap_or_default();
        if instance_id.is_empty() || !seen_instances.insert(instance_id.to_ascii_uppercase()) {
            continue;
        }

        let enumerator = read_dev_prop_string(dev_info.raw(), &dev_data, SPDRP_ENUMERATOR_NAME)
            .unwrap_or_default();
        let friendly = read_dev_prop_string(dev_info.raw(), &dev_data, SPDRP_FRIENDLYNAME)
            .unwrap_or_default();
        let desc = read_dev_prop_string(dev_info.raw(), &dev_data, SPDRP_DEVICEDESC)
            .unwrap_or_default();
        let name = if !friendly.trim().is_empty() {
            friendly.trim().to_owned()
        } else {
            desc.trim().to_owned()
        };
        if name.is_empty() {
            continue;
        }

        let vendor = read_dev_prop_string(dev_info.raw(), &dev_data, SPDRP_MFG)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Generic".into());
        let driver_service = read_dev_prop_string(dev_info.raw(), &dev_data, SPDRP_SERVICE)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        // Enrich DXGI GPU records from matching Display PnP devnodes 1:1 instead of duplicating them.
        if setup_class.eq_ignore_ascii_case("Display") {
            let inst_upper = instance_id.to_ascii_uppercase();
            let name_lower = name.to_ascii_lowercase();
            let matched_idx = gpu_match_keys
                .iter()
                .enumerate()
                .find(|&(idx, (pci_key, _))| !gpu_matched[idx] && inst_upper.contains(pci_key))
                .or_else(|| {
                    gpu_match_keys.iter().enumerate().find(|&(idx, (_, gpu_name_lower))| {
                        !gpu_matched[idx]
                            && !gpu_name_lower.is_empty()
                            && (name_lower.contains(gpu_name_lower)
                                || gpu_name_lower.contains(&name_lower))
                    })
                })
                .map(|(idx, _)| idx);

            if let Some(idx) = matched_idx {
                if let Some(gpu_atom) = gpu_atoms.get_mut(idx) {
                    if gpu_atom.driver_service.is_none() {
                        gpu_atom.driver_service = driver_service.clone();
                    }
                    gpu_atom.native_instance_id = instance_id.clone();
                    if problem_code != 0 {
                        gpu_atom.problem_code = problem_code;
                    }
                }
                gpu_matched[idx] = true;
                continue;
            }
        }

        // Skip virtual/software noise unless degraded with a problem code.
        if problem_code == 0 && is_virtual_noise(&setup_class, &enumerator, &name) {
            continue;
        }

        // Limit identical generic entries (e.g., 10 identical "HID-compliant consumer control device" nodes).
        if problem_code == 0 {
            let dedup_key = (setup_class.to_ascii_lowercase(), name.to_ascii_lowercase());
            let count = seen_name_counts.entry(dedup_key).or_insert(0);
            *count += 1;
            if *count > 2 {
                continue;
            }
        }

        let (bus_family, port_form) = map_bus_and_port(&enumerator, &instance_id, &name);
        let class = map_device_class(&setup_class, bus_family);
        let speed_mbps = if class == DeviceClass::net {
            nic_speeds.get(&name.to_ascii_lowercase()).copied()
        } else {
            None
        };

        let prefix = class_id_prefix(class);
        let seq = class_counters.entry(prefix).or_insert(0);
        let id = format!("{prefix}-{}", *seq);
        *seq += 1;

        let present_driver = driver_service.is_some() || problem_code == 0;
        let atom = RawDeviceAtom {
            id,
            name,
            class,
            vendor,
            bus_family,
            port_form,
            present_driver,
            problem_code,
            speed_mbps,
            max_mbps: None,
            vram_mb: None,
            driver_service,
            export_target: None,
            native_instance_id: instance_id,
        };

        if problem_code != 0 {
            degraded_candidates.push(atom);
        } else {
            let priority = class_priority(class);
            normal_candidates.push((priority, atom));
        }
    }

    normal_candidates.sort_by_key(|(prio, _)| *prio);

    let mut out = degraded_candidates;
    let remaining = MAX_NON_GPU_DEVICES.saturating_sub(out.len());
    out.extend(
        normal_candidates
            .into_iter()
            .take(remaining)
            .map(|(_, atom)| atom),
    );
    out
}

fn query_problem_code(dev_inst: u32) -> u32 {
    let mut status = CM_DEVNODE_STATUS_FLAGS::default();
    let mut problem = CM_PROB::default();
    let cr = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, dev_inst, 0) };
    if cr == CR_SUCCESS { problem.0 } else { 0 }
}

fn read_dev_prop_string(
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    prop: SETUP_DI_REGISTRY_PROPERTY,
) -> Option<String> {
    let mut required: u32 = 0;
    let _ = unsafe {
        SetupDiGetDeviceRegistryPropertyW(dev_info, dev_data, prop, None, None, Some(&mut required))
    };
    if required == 0 {
        return None;
    }
    let mut buf = vec![0u8; required as usize];
    let ok = unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            dev_info,
            dev_data,
            prop,
            None,
            Some(&mut buf),
            Some(&mut required),
        )
    };
    if ok.is_err() {
        return None;
    }
    let wide: Vec<u16> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_ne_bytes(c))
        .collect();
    let s = from_wide_slice(&wide);
    (!s.trim().is_empty()).then_some(s)
}

fn read_instance_id(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA) -> Option<String> {
    let mut required: u32 = 0;
    let _ = unsafe { SetupDiGetDeviceInstanceIdW(dev_info, dev_data, None, Some(&mut required)) };
    if required == 0 {
        return None;
    }
    let mut buf = vec![0u16; required as usize];
    let ok = unsafe {
        SetupDiGetDeviceInstanceIdW(dev_info, dev_data, Some(&mut buf), Some(&mut required))
    };
    if ok.is_err() {
        return None;
    }
    let s = from_wide_slice(&buf);
    (!s.trim().is_empty()).then_some(s)
}

fn is_interesting_setup_class(setup_class: &str) -> bool {
    matches!(
        setup_class.to_ascii_lowercase().as_str(),
        "display"
            | "diskdrive"
            | "net"
            | "usb"
            | "media"
            | "bluetooth"
            | "monitor"
            | "hidclass"
            | "scsiadapter"
    )
}

fn is_virtual_noise(setup_class: &str, enumerator: &str, name: &str) -> bool {
    let enum_u = enumerator.to_ascii_uppercase();
    let name_l = name.to_ascii_lowercase();
    if enum_u == "SWD" || enum_u == "ROOT" {
        return true;
    }
    if setup_class.eq_ignore_ascii_case("Net")
        && (name_l.contains("wan miniport")
            || name_l.contains("kernel debug")
            || name_l.contains("loopback")
            || name_l.contains("teredo"))
    {
        return true;
    }
    if setup_class.eq_ignore_ascii_case("Display")
        && name_l.contains("microsoft basic display")
    {
        return true;
    }
    false
}

fn map_device_class(setup_class: &str, bus_family: BusFamily) -> DeviceClass {
    match setup_class.to_ascii_lowercase().as_str() {
        "display" if bus_family == BusFamily::usb => DeviceClass::display,
        "display" => DeviceClass::gpu,
        "diskdrive" | "scsiadapter" => DeviceClass::storage,
        "net" => DeviceClass::net,
        "usb" => DeviceClass::usb,
        "monitor" => DeviceClass::display,
        "media" => DeviceClass::audio,
        "hidclass" => DeviceClass::input,
        "bluetooth" => DeviceClass::bluetooth,
        "system" => DeviceClass::system,
        _ => DeviceClass::other,
    }
}

fn class_id_prefix(class: DeviceClass) -> &'static str {
    match class {
        DeviceClass::gpu => "display-adapter",
        DeviceClass::storage => "disk",
        DeviceClass::net => "net",
        DeviceClass::usb => "usb",
        DeviceClass::display => "mon",
        DeviceClass::audio => "audio",
        DeviceClass::input => "hid",
        DeviceClass::bluetooth => "bt",
        DeviceClass::system => "sys",
        DeviceClass::other => "dev",
    }
}

fn class_priority(class: DeviceClass) -> u8 {
    match class {
        DeviceClass::gpu => 0,
        DeviceClass::storage => 1,
        DeviceClass::net => 2,
        DeviceClass::display => 3,
        DeviceClass::audio => 4,
        DeviceClass::bluetooth => 5,
        DeviceClass::usb => 6,
        DeviceClass::input => 7,
        DeviceClass::system => 8,
        DeviceClass::other => 9,
    }
}

fn map_bus_and_port(enumerator: &str, instance_id: &str, name: &str) -> (BusFamily, PortForm) {
    let enum_u = enumerator.to_ascii_uppercase();
    let inst_u = instance_id.to_ascii_uppercase();
    let name_l = name.to_ascii_lowercase();

    match enum_u.as_str() {
        "PCI" => {
            if name_l.contains("nvme") {
                (BusFamily::nvme, PortForm::m2)
            } else {
                (BusFamily::pci, PortForm::card_edge)
            }
        }
        "USB" | "USBSTOR" | "HID" => {
            if name_l.contains("type-c") || name_l.contains("usb-c") || name_l.contains("ucsi") {
                (BusFamily::usb, PortForm::type_c)
            } else {
                (BusFamily::usb, PortForm::type_a)
            }
        }
        "SCSI" | "IDE" => {
            if inst_u.contains("NVME") || name_l.contains("nvme") {
                (BusFamily::nvme, PortForm::m2)
            } else if name_l.contains("sata") || enum_u == "IDE" {
                (BusFamily::sata, PortForm::sata_bay)
            } else {
                (BusFamily::raid, PortForm::embedded)
            }
        }
        "BTH" | "BTHENUM" | "BTHLE" => (BusFamily::bluetooth, PortForm::radio),
        "ACPI" | "HDAUDIO" | "INTELAUDIO" => (BusFamily::acpi, PortForm::embedded),
        "SWD" | "ROOT" | "VMBUS" => (BusFamily::virtual_bus, PortForm::software),
        "DISPLAY" => (BusFamily::pci, PortForm::embedded),
        _ => (BusFamily::unknown, PortForm::unknown),
    }
}
