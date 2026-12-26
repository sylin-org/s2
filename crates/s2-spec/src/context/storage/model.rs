use crate::{PressureLevel, round_ratio};
use linqr::prelude::*;
use serde::{Deserialize, Serialize};
// ============================================================================
// 2. STORAGE VOLUMES (Archetype: Pool & Claims)
// ============================================================================

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BusFamily {
    pci,
    nvme,
    sata,
    usb,
    raid,
    bluetooth,
    acpi,
    virtual_bus,
    unknown,
}

#[derive(Clone, Debug)]
pub struct RawStorageVolumeAtom {
    pub id: String,
    pub mount: String,
    pub label: String,
    pub filesystem: String,
    pub bus: BusFamily,
    pub removable: bool,
    pub readonly: bool,
    pub total_mb: u64,
    pub available_mb: u64,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StorageVolume {
    pub id: String,
    pub mount: String,
    pub label: String,
    pub filesystem: String,
    pub bus: BusFamily,
    pub removable: bool,
    pub readonly: bool,
    /// Synthetic capability facet: true when volume supports Windows Volume Shadow Copy (NTFS/ReFS fixed).
    pub vss_capable: bool,
    pub total_mb: u64,
    pub used_mb: u64,
    pub available_mb: u64,
    /// Synthetic Stage-2 usage ratio (`0.0..=1.0`).
    pub usage_ratio: f64,
    /// Synthetic Stage-2 pressure classification.
    pub pressure: PressureLevel,
}

impl StorageVolume {
    pub fn from_atom(atom: RawStorageVolumeAtom) -> Self {
        let used_mb = atom.total_mb.saturating_sub(atom.available_mb);
        let usage_ratio = round_ratio(used_mb, atom.total_mb);
        let pressure = if atom.readonly {
            PressureLevel::ok
        } else {
            PressureLevel::from_ratio(usage_ratio)
        };
        let fs_upper = atom.filesystem.to_ascii_uppercase();
        let vss_capable =
            !atom.removable && !atom.readonly && (fs_upper == "NTFS" || fs_upper == "REFS");
        Self {
            id: atom.id,
            mount: atom.mount,
            label: atom.label,
            filesystem: atom.filesystem,
            bus: atom.bus,
            removable: atom.removable,
            readonly: atom.readonly,
            vss_capable,
            total_mb: atom.total_mb,
            used_mb,
            available_mb: atom.available_mb,
            usage_ratio,
            pressure,
        }
    }
}

#[rules]
impl StorageVolume {
    /// Writable filesystems degrade and risk allocation failures above 92% utilization.
    #[should("STORAGE_VOLUME_HEADROOM")]
    pub fn healthy_headroom(&self) -> bool {
        self.readonly || self.total_mb == 0 || self.usage_ratio < 0.92
    }
}
