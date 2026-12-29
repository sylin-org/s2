use crate::BusFamily;
use linqr::prelude::*;
use serde::{Deserialize, Serialize};
// ============================================================================
// 3. DEVICES & TOPOLOGY (Archetype: Topology & Bindings)
// ============================================================================

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceClass {
    gpu,
    storage,
    net,
    usb,
    display,
    audio,
    input,
    bluetooth,
    system,
    other,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectorType {
    pcie,
    m2_nvme,
    usb_c,
    usb_a,
    sata,
    display_out,
    wireless,
    internal,
    virtual_port,
    unknown,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PortForm {
    type_c,
    type_a,
    card_edge,
    m2,
    sata_bay,
    display_port,
    radio,
    embedded,
    software,
    unknown,
}

/// Decodes standard Windows ConfigManager `CM_PROB_*` problem codes into human-readable reasons.
pub fn decode_cm_problem(code: u32) -> &'static str {
    match code {
        0 => "OK",
        1 => "CM_PROB_NOT_CONFIGURED",
        10 => "CM_PROB_FAILED_START: This device cannot start",
        12 => "CM_PROB_NORMAL_CONFLICT: Not enough free resources",
        14 => "CM_PROB_NEED_RESTART: Restart required",
        18 => "CM_PROB_REINSTALL: Reinstall drivers",
        22 => "CM_PROB_DISABLED: Device is disabled",
        24 => "CM_PROB_DEVICE_NOT_THERE",
        28 => "CM_PROB_FAILED_INSTALL: Drivers not installed",
        31 => "CM_PROB_FAILED_ADD: Windows cannot load the drivers required for this device",
        32 => "CM_PROB_DISABLED_SERVICE",
        37 => "CM_PROB_FAILED_DRIVER_ENTRY",
        39 => "CM_PROB_DRIVER_FAILED_LOAD",
        43 => "CM_PROB_FAILED_POST_START: Device reported problems and was stopped",
        45 => "CM_PROB_PHANTOM: Hardware not currently connected",
        48 => "CM_PROB_DRIVER_BLOCKED",
        52 => "CM_PROB_UNSIGNED_DRIVER",
        _ => "CM_PROB_UNKNOWN: Device Manager reported a driver/hardware fault",
    }
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BindingState {
    bound,
    degraded,
    unbound,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DevicePort {
    /// Synthetic physical geometry (`usb_c`, `pcie`, `m2_nvme`, etc.) distinct from negotiated protocol speed.
    pub connector: ConnectorType,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceBus {
    pub family: BusFamily,
    pub speed_mbps: Option<u64>,
    pub max_mbps: Option<u64>,
    /// Synthetic Stage-2 true when negotiated link speed is strictly below rated capability.
    pub bottlenecked: bool,
}

#[derive(Clone, Debug)]
pub struct RawDeviceAtom {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub class: DeviceClass,
    pub vendor: String,
    pub bus_family: BusFamily,
    pub port_form: PortForm,
    pub present_driver: bool,
    pub problem_code: u32,
    pub speed_mbps: Option<u64>,
    pub max_mbps: Option<u64>,
    pub link_detail: Option<String>,
    pub vram_mb: Option<u64>,
    pub driver_service: Option<String>,
    pub driver_version: Option<String>,
    pub driver_date: Option<String>,
    pub export_target: Option<String>,
    pub native_instance_id: String,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub class: DeviceClass,
    pub vendor: String,
    pub binding: BindingState,
    pub problem_code: u32,
    /// Synthetic Stage-2 human-readable explanation of `problem_code`.
    pub problem_reason: String,
    pub port: DevicePort,
    pub bus: DeviceBus,
    pub link_detail: Option<String>,
    pub vram_mb: Option<u64>,
    pub driver_service: Option<String>,
    pub driver_version: Option<String>,
    pub driver_date: Option<String>,
    pub export_target: Option<String>,
    pub native_instance_id: String,
}

impl DeviceRecord {
    pub fn from_atom(atom: RawDeviceAtom) -> Self {
        let connector = match (atom.class, atom.bus_family, atom.port_form) {
            (_, _, PortForm::display_port) => ConnectorType::display_out,
            (DeviceClass::display, _, PortForm::unknown) => ConnectorType::display_out,
            (_, BusFamily::sata, _) | (_, _, PortForm::sata_bay) => ConnectorType::sata,
            (_, BusFamily::usb, PortForm::type_c) => ConnectorType::usb_c,
            (_, BusFamily::usb, PortForm::type_a) => ConnectorType::usb_a,
            (_, BusFamily::nvme, _) | (_, _, PortForm::m2) => ConnectorType::m2_nvme,
            (_, BusFamily::pci, _) | (_, _, PortForm::card_edge) => ConnectorType::pcie,
            (_, BusFamily::bluetooth, _) | (_, _, PortForm::radio) => ConnectorType::wireless,
            (_, BusFamily::virtual_bus, _) | (_, _, PortForm::software) => {
                ConnectorType::virtual_port
            }
            (_, BusFamily::acpi, _) | (_, _, PortForm::embedded) => ConnectorType::internal,
            _ => ConnectorType::unknown,
        };
        // CM_PROB_DISABLED means the device is administratively offline.
        // Keep the CM code visible even when an installed driver is present.
        let binding = if atom.problem_code == 22 {
            BindingState::unbound
        } else if atom.problem_code != 0 {
            BindingState::degraded
        } else if atom.present_driver {
            BindingState::bound
        } else {
            BindingState::unbound
        };
        let problem_reason = decode_cm_problem(atom.problem_code).to_owned();
        let bottlenecked = matches!(
            (atom.speed_mbps, atom.max_mbps),
            (Some(cur), Some(max)) if cur > 0 && cur < max
        );
        Self {
            id: atom.id,
            parent_id: atom.parent_id,
            name: atom.name,
            class: atom.class,
            vendor: atom.vendor,
            binding,
            problem_code: atom.problem_code,
            problem_reason,
            port: DevicePort { connector },
            bus: DeviceBus {
                family: atom.bus_family,
                speed_mbps: atom.speed_mbps,
                max_mbps: atom.max_mbps,
                bottlenecked,
            },
            link_detail: atom.link_detail,
            vram_mb: atom.vram_mb,
            driver_service: atom.driver_service,
            driver_version: atom.driver_version,
            driver_date: atom.driver_date,
            export_target: atom.export_target,
            native_instance_id: atom.native_instance_id,
        }
    }
}

#[rules]
impl DeviceRecord {
    /// Binding failures exclude administratively disabled devices.
    #[must("DEVICE_DRIVER_HEALTHY")]
    pub fn healthy_binding(&self) -> bool {
        self.binding != BindingState::degraded
    }

    /// Physical links (USB-C, PCIe, Ethernet) should negotiate at full rated bandwidth.
    #[should("DEVICE_LINK_FULL_SPEED")]
    pub fn unbottlenecked_link(&self) -> bool {
        !self.bus.bottlenecked
    }
}

/// Companion cross-domain relation rows powering `devices having exports where ...`.
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceExport {
    pub id: String,
    pub device_id: String,
    pub domain: String,
    pub target_id: String,
}
