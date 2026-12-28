use crate::memory::enumerate_dxgi_gpus;
use crate::storage::{probe_handle_bus_type, volume_disk_extents_map};
use crate::win32_util::{OwnedDevInfo, OwnedHandle, from_wide_slice, to_wide};
use s2_engine::S2Error;
use s2_spec::{BusFamily, DeviceClass, DeviceExport, DeviceRecord, PortForm, RawDeviceAtom};
use std::collections::{HashMap, HashSet};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_DEVNODE_STATUS_FLAGS, CM_Get_DevNode_Status, CM_Get_Device_IDW, CM_Get_Parent, CM_PROB,
    CR_SUCCESS, DIGCF_ALLCLASSES, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
    SETUP_DI_REGISTRY_PROPERTY, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
    SP_DEVINFO_DATA, SPDRP_CLASS, SPDRP_DEVICEDESC, SPDRP_ENUMERATOR_NAME, SPDRP_FRIENDLYNAME,
    SPDRP_MFG, SPDRP_SERVICE, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceInterfaceDetailW,
    SetupDiGetDevicePropertyW, SetupDiGetDeviceRegistryPropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_DriverDate, DEVPKEY_Device_DriverVersion, DEVPROP_TYPE_FILETIME,
    DEVPROP_TYPE_STRING, DEVPROP_TYPE_UINT32, DEVPROPTYPE,
};
use windows::Win32::Devices::Usb::{
    DeviceConnected, GUID_DEVINTERFACE_USB_HUB, IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX,
    IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2, IOCTL_USB_GET_NODE_INFORMATION,
    USB_NODE_CONNECTION_INFORMATION_EX, USB_NODE_CONNECTION_INFORMATION_EX_V2,
    USB_NODE_INFORMATION, UsbHub,
};
use windows::Win32::Foundation::{DEVPROPKEY, FILETIME, SYSTEMTIME};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, MIB_IF_ROW2, MIB_IF_TABLE2,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    GUID_DEVINTERFACE_DISK, IOCTL_STORAGE_GET_DEVICE_NUMBER, STORAGE_DEVICE_NUMBER,
};
use windows::Win32::System::Time::FileTimeToSystemTime;
use windows::core::{GUID, PCWSTR};

const MAX_NON_GPU_DEVICES: usize = 60;

const PCI_DEVPROP_FMTID: GUID = GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62);
const DEVPKEY_PCI_CURRENT_LINK_SPEED: DEVPROPKEY = DEVPROPKEY {
    fmtid: PCI_DEVPROP_FMTID,
    pid: 9,
};
const DEVPKEY_PCI_CURRENT_LINK_WIDTH: DEVPROPKEY = DEVPROPKEY {
    fmtid: PCI_DEVPROP_FMTID,
    pid: 10,
};
const DEVPKEY_PCI_MAX_LINK_SPEED: DEVPROPKEY = DEVPROPKEY {
    fmtid: PCI_DEVPROP_FMTID,
    pid: 11,
};
const DEVPKEY_PCI_MAX_LINK_WIDTH: DEVPROPKEY = DEVPROPKEY {
    fmtid: PCI_DEVPROP_FMTID,
    pid: 12,
};

#[derive(Clone, Debug)]
struct DiskInterfaceInfo {
    disk_number: Option<u32>,
    bus_family: BusFamily,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UsbLinkInfo {
    pub(crate) speed_mbps: u64,
    pub(crate) max_mbps: Option<u64>,
    pub(crate) link_detail: String,
}

// `USB_NODE_CONNECTION_INFORMATION_EX_V2_FLAGS` bitmask from Windows SDK `usbioctl.h`:
//   Bit 0 (0x01): DeviceIsOperatingAtSuperSpeedOrHigher
//   Bit 1 (0x02): DeviceIsSuperSpeedCapableOrHigher
//   Bit 2 (0x04): DeviceIsOperatingAtSuperSpeedPlusOrHigher
//   Bit 3 (0x08): DeviceIsSuperSpeedPlusCapableOrHigher
const USB_V2_OPERATING_SS: u32 = 0x01;
const USB_V2_CAPABLE_SS: u32 = 0x02;
const USB_V2_OPERATING_SSP: u32 = 0x04;
const USB_V2_CAPABLE_SSP: u32 = 0x08;

/// Decode USB negotiated link speed and rated capability from legacy `EX` (`Speed`, `bcdUSB`,
/// `DeviceIsHub`) combined with authoritative `EX_V2` SuperSpeed / SuperSpeedPlus `Flags`.
///
/// On Windows xHCI (`usbhub3.sys`), `IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX` frequently
/// caps `Speed` at `UsbHighSpeed (2)` for USB 3.x devices; `EX_V2` bit 0 (`0x01`) and bit 2
/// (`0x04`) are the authoritative indicators of active SuperSpeed / SuperSpeedPlus negotiation.
pub(crate) fn decode_usb_link_info(
    conn_speed: u8,
    bcd_usb: u16,
    is_hub: bool,
    v2_flags: u32,
) -> Option<UsbLinkInfo> {
    let operating_ssp = (v2_flags & USB_V2_OPERATING_SSP) != 0;
    let capable_ssp = (v2_flags & USB_V2_CAPABLE_SSP) != 0 || operating_ssp;
    let operating_ss = (v2_flags & USB_V2_OPERATING_SS) != 0 || operating_ssp;
    let capable_ss = (v2_flags & USB_V2_CAPABLE_SS) != 0 || operating_ss || bcd_usb >= 0x0300;

    let (speed_mbps, proto_label) = if operating_ssp {
        (10_000u64, "USB 3.1 SuperSpeed+")
    } else if operating_ss || conn_speed == 3 {
        (5_000u64, "USB 3.0 SuperSpeed")
    } else {
        match conn_speed {
            0 => (2u64, "USB 1.0 Low-Speed"),
            1 => (12u64, "USB 1.1 Full-Speed"),
            2 => (480u64, "USB 2.0 High-Speed"),
            _ => return None,
        }
    };

    // USB 3.x hubs are dual-tier companion devices (simultaneous 2.0 + 3.0 hub halves);
    // only non-hub peripherals running below their advertised SuperSpeed capability are bottlenecked.
    let max_mbps = if is_hub {
        Some(speed_mbps)
    } else if capable_ssp {
        Some(10_000u64.max(speed_mbps))
    } else if capable_ss {
        Some(5_000u64.max(speed_mbps))
    } else {
        Some(speed_mbps)
    };

    let link_detail = match max_mbps {
        Some(max) if speed_mbps < max => {
            format!("{proto_label} ({speed_mbps} / {max} Mbps)")
        }
        _ => format!("{proto_label} ({speed_mbps} Mbps)"),
    };

    Some(UsbLinkInfo {
        speed_mbps,
        max_mbps,
        link_detail,
    })
}

#[derive(Clone, Debug)]
struct PcieLinkInfo {
    speed_mbps: u64,
    max_mbps: Option<u64>,
    link_detail: String,
}

/// Counts present physical PCI Display-class PnP devnodes keyed by `VEN_XXXX&DEV_YYYY`.
/// Used to suppress phantom WDDM Indirect Display (e.g. DisplayLink) DXGI mirror adapters
/// while preserving every real physical GPU on multi-GPU hosts.
pub(crate) fn count_present_pci_display_adapters() -> HashMap<String, usize> {
    const GUID_DEVCLASS_DISPLAY: GUID = GUID::from_u128(0x4d36e968_e325_11ce_bfc1_08002be10318);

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

fn extract_usb_vid_pid(instance_upper: &str) -> Option<(u16, u16)> {
    let vid_pos = instance_upper.find("VID_")?;
    let rest = &instance_upper[vid_pos..];
    if rest.len() < 17 || !rest[8..].starts_with("&PID_") {
        return None;
    }
    let vid = u16::from_str_radix(&rest[4..8], 16).ok()?;
    let pid = u16::from_str_radix(&rest[13..17], 16).ok()?;
    Some((vid, pid))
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
            parent_id: None,
            name: gpu.name.clone(),
            class: DeviceClass::gpu,
            vendor: gpu.vendor,
            bus_family: BusFamily::pci,
            port_form: PortForm::card_edge,
            present_driver: true,
            problem_code: 0,
            speed_mbps: None,
            max_mbps: None,
            link_detail: None,
            vram_mb: Some(gpu.dedicated_vram_mb),
            driver_service: None,
            driver_version: None,
            driver_date: None,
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

    // 3. Physical disk <-> logical volume correlation & real storage bus types
    let disk_to_volumes = volume_disk_extents_map();
    let disk_interfaces = collect_disk_interface_info();

    // 4. Best-effort USB hub port link speed & protocol probe
    let usb_links = collect_usb_link_speeds();

    // 5. Present PnP hardware devices via SetupAPI + CfgMgr32
    let mut inst_to_devinst: HashMap<String, u32> = HashMap::new();
    let pnp_atoms = enumerate_pnp_devices(
        &mut gpu_atoms,
        &gpu_match_keys,
        &nic_speeds,
        &disk_interfaces,
        &disk_to_volumes,
        &usb_links,
        &mut inst_to_devinst,
        &mut exports,
    );

    // 6. Combine all final atoms and resolve parent-child hardware tree via CM_Get_Parent
    let mut all_atoms: Vec<RawDeviceAtom> = Vec::with_capacity(gpu_atoms.len() + pnp_atoms.len());
    all_atoms.extend(gpu_atoms);
    all_atoms.extend(pnp_atoms);

    resolve_parent_links(&mut all_atoms, &inst_to_devinst);

    let records: Vec<DeviceRecord> = all_atoms.into_iter().map(DeviceRecord::from_atom).collect();

    Ok((records, exports))
}

fn resolve_parent_links(atoms: &mut [RawDeviceAtom], inst_to_devinst: &HashMap<String, u32>) {
    let inst_to_id: HashMap<String, String> = atoms
        .iter()
        .map(|a| (a.native_instance_id.to_ascii_uppercase(), a.id.clone()))
        .collect();

    for atom in atoms.iter_mut() {
        let key = atom.native_instance_id.to_ascii_uppercase();
        let Some(&start_devinst) = inst_to_devinst.get(&key) else {
            continue;
        };

        let mut cur = start_devinst;
        for _ in 0..16 {
            let mut parent: u32 = 0;
            let cr = unsafe { CM_Get_Parent(&mut parent, cur, 0) };
            if cr != CR_SUCCESS || parent == 0 || parent == cur {
                break;
            }
            if let Some(parent_inst_id) = read_cm_device_id(parent) {
                let parent_upper = parent_inst_id.to_ascii_uppercase();
                if let Some(parent_id) = inst_to_id.get(&parent_upper)
                    && parent_id != &atom.id
                {
                    atom.parent_id = Some(parent_id.clone());
                    break;
                }
            }
            cur = parent;
        }
    }
}

fn read_cm_device_id(dev_inst: u32) -> Option<String> {
    let mut buf = [0u16; 512];
    let cr = unsafe { CM_Get_Device_IDW(dev_inst, &mut buf, 0) };
    if cr != CR_SUCCESS {
        return None;
    }
    let s = from_wide_slice(&buf);
    (!s.trim().is_empty()).then_some(s)
}

fn collect_nic_link_speeds() -> HashMap<String, u64> {
    let mut map = HashMap::new();
    let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    let status = unsafe { GetIfTable2(&mut table_ptr) };
    if status.is_err() || table_ptr.is_null() {
        return map;
    }

    let count = unsafe { (*table_ptr).NumEntries as usize };
    let rows_ptr = unsafe { std::ptr::addr_of!((*table_ptr).Table).cast::<MIB_IF_ROW2>() };
    let rows = unsafe { std::slice::from_raw_parts(rows_ptr, count) };

    for row in rows {
        let desc = from_wide_slice(&row.Description)
            .trim()
            .to_ascii_lowercase();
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

/// Infer standard Ethernet rated maximum speed (Mbps) from NIC adapter name.
pub(crate) fn infer_nic_rated_mbps(name: &str) -> Option<u64> {
    let lower = name.to_ascii_lowercase();
    if lower.contains("10gbe")
        || lower.contains("10 gigabit")
        || lower.contains("10g ")
        || lower.ends_with(" 10g")
        || lower.contains("10-gigabit")
    {
        Some(10_000)
    } else if lower.contains("2.5gbe") || lower.contains("2.5g") || lower.contains("2.5 gigabit") {
        Some(2_500)
    } else if lower.contains("5gbe") || lower.contains("5 gigabit") || lower.contains("5gbase") {
        Some(5_000)
    } else if lower.contains("gigabit") || lower.contains("gbe") {
        Some(1_000)
    } else {
        None
    }
}

fn collect_disk_interface_info() -> HashMap<String, DiskInterfaceInfo> {
    let mut map = HashMap::new();
    let dev_info = match unsafe {
        SetupDiGetClassDevsW(
            Some(&GUID_DEVINTERFACE_DISK),
            None,
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    } {
        Ok(h) if !h.is_invalid() => OwnedDevInfo(h),
        _ => return map,
    };

    let mut index: u32 = 0;
    loop {
        let mut iface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        let ok = unsafe {
            SetupDiEnumDeviceInterfaces(
                dev_info.raw(),
                None,
                &GUID_DEVINTERFACE_DISK,
                index,
                &mut iface_data,
            )
        };
        if ok.is_err() {
            break;
        }
        index += 1;

        let Some((device_path, dev_data)) =
            read_interface_detail_and_devinfo(dev_info.raw(), &iface_data)
        else {
            continue;
        };
        let Some(instance_id) = read_instance_id(dev_info.raw(), &dev_data) else {
            continue;
        };

        let path_w = to_wide(&device_path);
        let handle = match unsafe {
            CreateFileW(
                PCWSTR(path_w.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        } {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => continue,
        };

        let mut dev_num = STORAGE_DEVICE_NUMBER::default();
        let mut returned: u32 = 0;
        let num_ok = unsafe {
            DeviceIoControl(
                handle.raw(),
                IOCTL_STORAGE_GET_DEVICE_NUMBER,
                None,
                0,
                Some((&mut dev_num as *mut STORAGE_DEVICE_NUMBER).cast()),
                std::mem::size_of::<STORAGE_DEVICE_NUMBER>() as u32,
                Some(&mut returned),
                None,
            )
        };
        let disk_number = num_ok.is_ok().then_some(dev_num.DeviceNumber);
        let bus_family = probe_handle_bus_type(handle.raw());

        map.insert(
            instance_id.to_ascii_uppercase(),
            DiskInterfaceInfo {
                disk_number,
                bus_family,
            },
        );
    }

    map
}

fn collect_usb_link_speeds() -> HashMap<(u16, u16), UsbLinkInfo> {
    let mut map = HashMap::new();
    let dev_info = match unsafe {
        SetupDiGetClassDevsW(
            Some(&GUID_DEVINTERFACE_USB_HUB),
            None,
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    } {
        Ok(h) if !h.is_invalid() => OwnedDevInfo(h),
        _ => return map,
    };

    let mut index: u32 = 0;
    loop {
        let mut iface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        let ok = unsafe {
            SetupDiEnumDeviceInterfaces(
                dev_info.raw(),
                None,
                &GUID_DEVINTERFACE_USB_HUB,
                index,
                &mut iface_data,
            )
        };
        if ok.is_err() {
            break;
        }
        index += 1;

        let Some((hub_path, _)) = read_interface_detail_and_devinfo(dev_info.raw(), &iface_data)
        else {
            continue;
        };

        let hub_path_w = to_wide(&hub_path);
        let handle = match unsafe {
            CreateFileW(
                PCWSTR(hub_path_w.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        } {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => continue,
        };

        let mut node_info = USB_NODE_INFORMATION {
            NodeType: UsbHub,
            ..Default::default()
        };
        let mut returned: u32 = 0;
        let hub_ok = unsafe {
            DeviceIoControl(
                handle.raw(),
                IOCTL_USB_GET_NODE_INFORMATION,
                Some((&node_info as *const USB_NODE_INFORMATION).cast()),
                std::mem::size_of::<USB_NODE_INFORMATION>() as u32,
                Some((&mut node_info as *mut USB_NODE_INFORMATION).cast()),
                std::mem::size_of::<USB_NODE_INFORMATION>() as u32,
                Some(&mut returned),
                None,
            )
        };
        if hub_ok.is_err() {
            continue;
        }

        let num_ports = unsafe { node_info.u.HubInformation.HubDescriptor.bNumberOfPorts } as u32;
        if num_ports == 0 || num_ports > 64 {
            continue;
        }

        for port in 1..=num_ports {
            let mut conn = USB_NODE_CONNECTION_INFORMATION_EX {
                ConnectionIndex: port,
                ..Default::default()
            };
            let mut conn_ret: u32 = 0;
            let conn_ok = unsafe {
                DeviceIoControl(
                    handle.raw(),
                    IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX,
                    Some((&conn as *const USB_NODE_CONNECTION_INFORMATION_EX).cast()),
                    std::mem::size_of::<USB_NODE_CONNECTION_INFORMATION_EX>() as u32,
                    Some((&mut conn as *mut USB_NODE_CONNECTION_INFORMATION_EX).cast()),
                    std::mem::size_of::<USB_NODE_CONNECTION_INFORMATION_EX>() as u32,
                    Some(&mut conn_ret),
                    None,
                )
            };
            let conn_status = conn.ConnectionStatus;
            if conn_ok.is_err() || conn_status != DeviceConnected {
                continue;
            }

            let vid = conn.DeviceDescriptor.idVendor;
            let pid = conn.DeviceDescriptor.idProduct;
            if vid == 0 && pid == 0 {
                continue;
            }
            let bcd_usb = conn.DeviceDescriptor.bcdUSB;
            let conn_speed = conn.Speed;
            let is_hub = conn.DeviceIsHub;

            // Optional V2 query to distinguish SuperSpeed (5 Gbps) vs SuperSpeedPlus (10 Gbps+)
            let mut v2 = USB_NODE_CONNECTION_INFORMATION_EX_V2 {
                ConnectionIndex: port,
                Length: std::mem::size_of::<USB_NODE_CONNECTION_INFORMATION_EX_V2>() as u32,
                ..Default::default()
            };
            v2.SupportedUsbProtocols.ul = 0x07; // Usb110 | Usb200 | Usb300
            let mut v2_ret: u32 = 0;
            let v2_ok = unsafe {
                DeviceIoControl(
                    handle.raw(),
                    IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2,
                    Some((&v2 as *const USB_NODE_CONNECTION_INFORMATION_EX_V2).cast()),
                    std::mem::size_of::<USB_NODE_CONNECTION_INFORMATION_EX_V2>() as u32,
                    Some((&mut v2 as *mut USB_NODE_CONNECTION_INFORMATION_EX_V2).cast()),
                    std::mem::size_of::<USB_NODE_CONNECTION_INFORMATION_EX_V2>() as u32,
                    Some(&mut v2_ret),
                    None,
                )
            };

            let v2_flags = if v2_ok.is_ok() {
                unsafe { v2.Flags.ul }
            } else {
                0
            };

            let Some(candidate) = decode_usb_link_info(conn_speed, bcd_usb, is_hub, v2_flags)
            else {
                continue;
            };
            map.entry((vid, pid))
                .and_modify(|existing: &mut UsbLinkInfo| {
                    if candidate.speed_mbps > existing.speed_mbps {
                        *existing = candidate.clone();
                    }
                })
                .or_insert(candidate);
        }
    }

    map
}

fn read_interface_detail_and_devinfo(
    dev_info: HDEVINFO,
    iface_data: &SP_DEVICE_INTERFACE_DATA,
) -> Option<(String, SP_DEVINFO_DATA)> {
    let mut required: u32 = 0;
    let _ = unsafe {
        SetupDiGetDeviceInterfaceDetailW(dev_info, iface_data, None, 0, Some(&mut required), None)
    };
    if required == 0
        || (required as usize) < std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>()
    {
        return None;
    }

    let mut buf = vec![0u8; required as usize];
    let detail_ptr = buf.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    unsafe {
        (*detail_ptr).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
    }

    let mut dev_data = SP_DEVINFO_DATA {
        cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };
    let ok = unsafe {
        SetupDiGetDeviceInterfaceDetailW(
            dev_info,
            iface_data,
            Some(detail_ptr),
            required,
            None,
            Some(&mut dev_data),
        )
    };
    if ok.is_err() {
        return None;
    }

    let path_off = std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
    if buf.len() <= path_off {
        return None;
    }
    let wide: Vec<u16> = buf[path_off..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_ne_bytes(c))
        .collect();
    let path = from_wide_slice(&wide);
    (!path.trim().is_empty()).then_some((path, dev_data))
}

// Join the precomputed device indexes in a single enumeration pass.
#[allow(clippy::too_many_arguments)]
fn enumerate_pnp_devices(
    gpu_atoms: &mut [RawDeviceAtom],
    gpu_match_keys: &[(String, String)],
    nic_speeds: &HashMap<String, u64>,
    disk_interfaces: &HashMap<String, DiskInterfaceInfo>,
    disk_to_volumes: &HashMap<u32, Vec<String>>,
    usb_links: &HashMap<(u16, u16), UsbLinkInfo>,
    inst_to_devinst: &mut HashMap<String, u32>,
    exports: &mut Vec<DeviceExport>,
) -> Vec<RawDeviceAtom> {
    let dev_info =
        match unsafe { SetupDiGetClassDevsW(None, None, None, DIGCF_PRESENT | DIGCF_ALLCLASSES) } {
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
        let setup_class =
            read_dev_prop_string(dev_info.raw(), &dev_data, SPDRP_CLASS).unwrap_or_default();

        if problem_code == 0 && !is_interesting_setup_class(&setup_class) {
            continue;
        }

        let instance_id = read_instance_id(dev_info.raw(), &dev_data).unwrap_or_default();
        let inst_upper = instance_id.to_ascii_uppercase();
        if instance_id.is_empty() || !seen_instances.insert(inst_upper.clone()) {
            continue;
        }

        let enumerator = read_dev_prop_string(dev_info.raw(), &dev_data, SPDRP_ENUMERATOR_NAME)
            .unwrap_or_default();
        let friendly =
            read_dev_prop_string(dev_info.raw(), &dev_data, SPDRP_FRIENDLYNAME).unwrap_or_default();
        let desc =
            read_dev_prop_string(dev_info.raw(), &dev_data, SPDRP_DEVICEDESC).unwrap_or_default();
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
        let driver_version =
            read_devprop_string(dev_info.raw(), &dev_data, &DEVPKEY_Device_DriverVersion);
        let driver_date =
            read_devprop_filetime_date(dev_info.raw(), &dev_data, &DEVPKEY_Device_DriverDate);

        // Enrich DXGI GPU records from matching Display PnP devnodes 1:1 instead of duplicating them.
        if setup_class.eq_ignore_ascii_case("Display") {
            let name_lower = name.to_ascii_lowercase();
            let matched_idx = gpu_match_keys
                .iter()
                .enumerate()
                .find(|&(idx, (pci_key, _))| !gpu_matched[idx] && inst_upper.contains(pci_key))
                .or_else(|| {
                    gpu_match_keys
                        .iter()
                        .enumerate()
                        .find(|&(idx, (_, gpu_name_lower))| {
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
                    gpu_atom.driver_version = driver_version;
                    gpu_atom.driver_date = driver_date;
                    gpu_atom.native_instance_id = instance_id.clone();
                    if problem_code != 0 {
                        gpu_atom.problem_code = problem_code;
                    }
                    if let Some(pcie) = read_pcie_link_info(dev_info.raw(), &dev_data, true) {
                        gpu_atom.speed_mbps = Some(pcie.speed_mbps);
                        gpu_atom.max_mbps = pcie.max_mbps;
                        gpu_atom.link_detail = Some(pcie.link_detail);
                    }
                }
                inst_to_devinst.insert(inst_upper, dev_data.DevInst);
                gpu_matched[idx] = true;
                continue;
            }
        }

        // Skip virtual/software noise unless degraded with a problem code.
        if problem_code == 0 && is_virtual_noise(&setup_class, &enumerator, &name) {
            continue;
        }

        // Limit identical generic entries (e.g., 10 identical "HID-compliant consumer control device" nodes),
        // while keeping all storage drives and controllers so parent-child topology links stay intact.
        if problem_code == 0 && !is_storage_setup_class(&setup_class) {
            let dedup_key = (setup_class.to_ascii_lowercase(), name.to_ascii_lowercase());
            let count = seen_name_counts.entry(dedup_key).or_insert(0);
            *count += 1;
            if *count > 2 {
                continue;
            }
        }

        let disk_info = disk_interfaces.get(&inst_upper);
        let (bus_family, port_form) = map_bus_and_port(
            &setup_class,
            &enumerator,
            &instance_id,
            &name,
            disk_info.map(|d| d.bus_family),
        );
        let class = map_device_class(&setup_class, bus_family);

        let prefix = class_id_prefix(class);
        let seq = class_counters.entry(prefix).or_insert(0);
        let id = format!("{prefix}-{}", *seq);
        *seq += 1;

        // Compute link speed, rated max speed, and link_detail by bus/class physics.
        let mut speed_mbps: Option<u64> = None;
        let mut max_mbps: Option<u64> = None;
        let mut link_detail: Option<String> = None;

        if class == DeviceClass::net
            && let Some(&cur) = nic_speeds.get(&name.to_ascii_lowercase())
            && cur > 0
        {
            speed_mbps = Some(cur);
            if let Some(rated) = infer_nic_rated_mbps(&name) {
                let eff_max = rated.max(cur);
                max_mbps = Some(eff_max);
                link_detail = Some(format!("{cur} / {eff_max} Mbps"));
            } else {
                link_detail = Some(format!("{cur} Mbps"));
            }
        }

        if link_detail.is_none()
            && enumerator.eq_ignore_ascii_case("PCI")
            && let Some(pcie) =
                read_pcie_link_info(dev_info.raw(), &dev_data, class == DeviceClass::gpu)
        {
            speed_mbps = Some(pcie.speed_mbps);
            max_mbps = pcie.max_mbps;
            link_detail = Some(pcie.link_detail);
        }

        if link_detail.is_none()
            && (bus_family == BusFamily::usb || enumerator.eq_ignore_ascii_case("USB"))
            && let Some(vp) = extract_usb_vid_pid(&inst_upper)
            && let Some(usb) = usb_links.get(&vp)
        {
            speed_mbps = Some(usb.speed_mbps);
            max_mbps = usb.max_mbps;
            link_detail = Some(usb.link_detail.clone());
        }

        // Cross-domain storage exports for physical disks backed by mounted volumes
        let mut export_target: Option<String> = None;
        if let Some(d_info) = disk_info
            && let Some(disk_num) = d_info.disk_number
            && let Some(vols) = disk_to_volumes.get(&disk_num)
            && !vols.is_empty()
        {
            let target_str = vols
                .iter()
                .map(|v| format!("storage/{v}"))
                .collect::<Vec<_>>()
                .join(", ");
            export_target = Some(target_str);
            for vol_id in vols {
                exports.push(DeviceExport {
                    id: format!("exp-{id}-{vol_id}"),
                    device_id: id.clone(),
                    domain: "storage".into(),
                    target_id: vol_id.clone(),
                });
            }
        }

        inst_to_devinst.insert(inst_upper, dev_data.DevInst);

        let present_driver = driver_service.is_some() || problem_code == 0;
        let atom = RawDeviceAtom {
            id,
            parent_id: None,
            name,
            class,
            vendor,
            bus_family,
            port_form,
            present_driver,
            problem_code,
            speed_mbps,
            max_mbps,
            link_detail,
            vram_mb: None,
            driver_service,
            driver_version,
            driver_date,
            export_target,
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

    // Prune any storage exports whose device was truncated past MAX_NON_GPU_DEVICES.
    let kept_ids: HashSet<&str> = gpu_atoms
        .iter()
        .chain(out.iter())
        .map(|a| a.id.as_str())
        .collect();
    exports.retain(|e| kept_ids.contains(e.device_id.as_str()));

    out
}

fn pcie_gen_lane_mbps(pcie_gen: u32) -> Option<u64> {
    match pcie_gen {
        1 => Some(2_000),
        2 => Some(4_000),
        3 => Some(7_877),
        4 => Some(15_754),
        5 => Some(31_508),
        6 => Some(63_015),
        _ => None,
    }
}

fn read_pcie_link_info(
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    is_gpu: bool,
) -> Option<PcieLinkInfo> {
    let cur_gen = read_devprop_u32(dev_info, dev_data, &DEVPKEY_PCI_CURRENT_LINK_SPEED)?;
    let cur_width = read_devprop_u32(dev_info, dev_data, &DEVPKEY_PCI_CURRENT_LINK_WIDTH)?;
    if cur_gen == 0 || cur_width == 0 {
        return None;
    }

    let max_gen =
        read_devprop_u32(dev_info, dev_data, &DEVPKEY_PCI_MAX_LINK_SPEED).filter(|&v| v > 0);
    let max_width =
        read_devprop_u32(dev_info, dev_data, &DEVPKEY_PCI_MAX_LINK_WIDTH).filter(|&v| v > 0);

    let cur_lane = pcie_gen_lane_mbps(cur_gen)?;
    let cur_mbps = cur_lane.saturating_mul(cur_width as u64);

    match (max_gen, max_width) {
        (Some(mg), Some(mw)) => {
            let max_lane = pcie_gen_lane_mbps(mg).unwrap_or(cur_lane);
            let max_mbps = max_lane.saturating_mul(mw as u64).max(cur_mbps);

            if cur_width < mw {
                // Physical lane width narrower than card capability -> genuine PCIe slot bottleneck.
                Some(PcieLinkInfo {
                    speed_mbps: cur_mbps,
                    max_mbps: Some(max_mbps),
                    link_detail: format!("PCIe Gen{cur_gen} x{cur_width} (max Gen{mg} x{mw})"),
                })
            } else if cur_gen < mg {
                if is_gpu {
                    // GPUs dynamically downclock PCIe Gen at idle (ASPM/power-saving) while preserving x16 lanes.
                    Some(PcieLinkInfo {
                        speed_mbps: max_mbps,
                        max_mbps: Some(max_mbps),
                        link_detail: format!(
                            "PCIe Gen{cur_gen} x{cur_width} (idle / max Gen{mg} x{mw})"
                        ),
                    })
                } else {
                    Some(PcieLinkInfo {
                        speed_mbps: cur_mbps,
                        max_mbps: Some(max_mbps),
                        link_detail: format!("PCIe Gen{cur_gen} x{cur_width} (max Gen{mg} x{mw})"),
                    })
                }
            } else {
                Some(PcieLinkInfo {
                    speed_mbps: cur_mbps,
                    max_mbps: Some(max_mbps),
                    link_detail: format!("PCIe Gen{cur_gen} x{cur_width}"),
                })
            }
        }
        _ => Some(PcieLinkInfo {
            speed_mbps: cur_mbps,
            max_mbps: None,
            link_detail: format!("PCIe Gen{cur_gen} x{cur_width}"),
        }),
    }
}

fn read_devprop_u32(
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<u32> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut buf = [0u8; 4];
    let mut required: u32 = 0;
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            dev_data,
            key,
            &mut prop_type,
            Some(&mut buf),
            Some(&mut required),
            0,
        )
    };
    if ok.is_err() || prop_type != DEVPROP_TYPE_UINT32 || required < 4 {
        return None;
    }
    Some(u32::from_ne_bytes(buf))
}

fn read_devprop_string(
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<String> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut required: u32 = 0;
    let _ = unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            dev_data,
            key,
            &mut prop_type,
            None,
            Some(&mut required),
            0,
        )
    };
    if required == 0 {
        return None;
    }
    let mut buf = vec![0u8; required as usize];
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            dev_data,
            key,
            &mut prop_type,
            Some(&mut buf),
            Some(&mut required),
            0,
        )
    };
    if ok.is_err() || prop_type != DEVPROP_TYPE_STRING {
        return None;
    }
    let wide: Vec<u16> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_ne_bytes(c))
        .collect();
    let s = from_wide_slice(&wide).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

fn read_devprop_filetime_date(
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<String> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut buf = [0u8; 8];
    let mut required: u32 = 0;
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            dev_data,
            key,
            &mut prop_type,
            Some(&mut buf),
            Some(&mut required),
            0,
        )
    };
    if ok.is_err() || prop_type != DEVPROP_TYPE_FILETIME || required < 8 {
        return None;
    }
    let ft = FILETIME {
        dwLowDateTime: u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]),
        dwHighDateTime: u32::from_ne_bytes([buf[4], buf[5], buf[6], buf[7]]),
    };
    let mut st = SYSTEMTIME::default();
    unsafe { FileTimeToSystemTime(&ft, &mut st) }.ok()?;
    if st.wYear < 1980 {
        return None;
    }
    Some(format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay))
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

fn is_storage_setup_class(setup_class: &str) -> bool {
    matches!(
        setup_class.to_ascii_lowercase().as_str(),
        "diskdrive" | "scsiadapter" | "hdc"
    )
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
            | "hdc"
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
    if setup_class.eq_ignore_ascii_case("Display") && name_l.contains("microsoft basic display") {
        return true;
    }
    false
}

fn map_device_class(setup_class: &str, bus_family: BusFamily) -> DeviceClass {
    match setup_class.to_ascii_lowercase().as_str() {
        "display" if bus_family == BusFamily::usb => DeviceClass::display,
        "display" => DeviceClass::gpu,
        "diskdrive" | "scsiadapter" | "hdc" => DeviceClass::storage,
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

fn map_bus_and_port(
    setup_class: &str,
    enumerator: &str,
    instance_id: &str,
    name: &str,
    probed_disk_bus: Option<BusFamily>,
) -> (BusFamily, PortForm) {
    let enum_u = enumerator.to_ascii_uppercase();
    let inst_u = instance_id.to_ascii_uppercase();
    let name_l = name.to_ascii_lowercase();

    // Monitors always attach via display outputs rather than raw PCIe card edges.
    if setup_class.eq_ignore_ascii_case("Monitor") || enum_u == "DISPLAY" {
        return (BusFamily::pci, PortForm::display_port);
    }

    // Prefer exact IOCTL_STORAGE_QUERY_PROPERTY BusType when available for DiskDrive devices.
    if let Some(bus) = probed_disk_bus
        && bus != BusFamily::unknown
    {
        let port = match bus {
            BusFamily::nvme => PortForm::m2,
            BusFamily::sata => PortForm::sata_bay,
            BusFamily::usb => {
                if name_l.contains("type-c") || name_l.contains("usb-c") {
                    PortForm::type_c
                } else {
                    PortForm::type_a
                }
            }
            BusFamily::raid => PortForm::embedded,
            BusFamily::virtual_bus => PortForm::software,
            _ => PortForm::embedded,
        };
        return (bus, port);
    }

    match enum_u.as_str() {
        "PCI" => {
            if name_l.contains("nvme") || name_l.contains("nvm express") {
                (BusFamily::nvme, PortForm::m2)
            } else if name_l.contains("sata")
                || name_l.contains("ahci")
                || setup_class.eq_ignore_ascii_case("hdc")
            {
                (BusFamily::sata, PortForm::sata_bay)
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
        _ => (BusFamily::unknown, PortForm::unknown),
    }
}
