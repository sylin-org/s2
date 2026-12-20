use crate::win32_util::{OwnedHandle, bytes_to_mb, from_wide_slice, to_wide};
use s2_engine::S2Error;
use s2_spec::{BusFamily, RawStorageVolumeAtom, StorageVolume};
use std::collections::HashMap;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW,
    GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    DISK_EXTENT, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_ADAPTER_DESCRIPTOR,
    STORAGE_PROPERTY_QUERY, StorageAdapterProperty, VOLUME_DISK_EXTENTS,
};
use windows::core::PCWSTR;

/// `CTL_CODE(IOCTL_VOLUME_BASE ('V'), 0, METHOD_BUFFERED, FILE_ANY_ACCESS)`.
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const FILE_READ_ONLY_VOLUME: u32 = 0x0008_0000;

pub fn collect_storage_volumes() -> Result<Vec<StorageVolume>, S2Error> {
    let mask = unsafe { GetLogicalDrives() };
    let mut volumes = Vec::new();

    for bit in 0u32..26 {
        if (mask & (1u32 << bit)) == 0 {
            continue;
        }
        let letter_upper = (b'A' + bit as u8) as char;
        let letter_lower = (b'a' + bit as u8) as char;
        let mount = format!("{letter_upper}:\\");
        let mount_w = to_wide(&mount);

        let drive_type = unsafe { GetDriveTypeW(PCWSTR(mount_w.as_ptr())) };
        if drive_type != DRIVE_FIXED && drive_type != DRIVE_REMOVABLE {
            continue;
        }
        let removable = drive_type == DRIVE_REMOVABLE;

        let mut label_buf = [0u16; 261];
        let mut fs_buf = [0u16; 64];
        let mut flags: u32 = 0;

        let vol_ok = unsafe {
            GetVolumeInformationW(
                PCWSTR(mount_w.as_ptr()),
                Some(&mut label_buf),
                None,
                None,
                Some(&mut flags),
                Some(&mut fs_buf),
            )
        };
        if vol_ok.is_err() {
            // Empty removable drive or unformatted/unready volume.
            continue;
        }

        let mut free_avail: u64 = 0;
        let mut total_bytes: u64 = 0;
        let mut total_free: u64 = 0;
        let space_ok = unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(mount_w.as_ptr()),
                Some(&mut free_avail),
                Some(&mut total_bytes),
                Some(&mut total_free),
            )
        };
        if space_ok.is_err() || total_bytes == 0 {
            continue;
        }

        let label = from_wide_slice(&label_buf).trim().to_owned();
        let filesystem = from_wide_slice(&fs_buf).trim().to_owned();
        let readonly = (flags & FILE_READ_ONLY_VOLUME) != 0;
        let bus = probe_volume_bus(letter_upper);

        volumes.push(StorageVolume::from_atom(RawStorageVolumeAtom {
            id: letter_lower.to_string(),
            mount,
            label,
            filesystem,
            bus,
            removable,
            readonly,
            total_mb: bytes_to_mb(total_bytes),
            available_mb: bytes_to_mb(free_avail),
        }));
    }

    Ok(volumes)
}

/// Probe the real physical storage bus (`NVMe`, `SATA`, `USB`, `RAID`, `Virtual`)
/// using metadata-only `CreateFileW(r"\\.\X:", 0, ...)` + `IOCTL_STORAGE_QUERY_PROPERTY`.
fn probe_volume_bus(drive_letter: char) -> BusFamily {
    let dev_path = format!(r"\\.\{drive_letter}:");
    let dev_path_w = to_wide(&dev_path);

    let handle = match unsafe {
        CreateFileW(
            PCWSTR(dev_path_w.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    } {
        Ok(h) if !h.is_invalid() => OwnedHandle(h),
        _ => return BusFamily::unknown,
    };

    probe_handle_bus_type(handle.raw())
}

/// Probe `STORAGE_ADAPTER_DESCRIPTOR::BusType` on an open volume or physical disk handle.
pub(crate) fn probe_handle_bus_type(handle: HANDLE) -> BusFamily {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageAdapterProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0u8; 1],
    };

    let mut desc = STORAGE_ADAPTER_DESCRIPTOR::default();
    let mut returned: u32 = 0;

    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&query as *const STORAGE_PROPERTY_QUERY).cast()),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some((&mut desc as *mut STORAGE_ADAPTER_DESCRIPTOR).cast()),
            std::mem::size_of::<STORAGE_ADAPTER_DESCRIPTOR>() as u32,
            Some(&mut returned),
            None,
        )
    };
    if ok.is_err() {
        return BusFamily::unknown;
    }

    map_storage_bus_type(desc.BusType)
}

/// Correlate logical drive volumes (`C:`, `D:`, ...) to physical disk numbers (`DiskNumber`)
/// using `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` on metadata-only volume handles.
pub(crate) fn volume_disk_extents_map() -> HashMap<u32, Vec<String>> {
    let mask = unsafe { GetLogicalDrives() };
    let mut disk_to_volumes: HashMap<u32, Vec<String>> = HashMap::new();

    for bit in 0u32..26 {
        if (mask & (1u32 << bit)) == 0 {
            continue;
        }
        let letter_upper = (b'A' + bit as u8) as char;
        let letter_lower = (b'a' + bit as u8) as char;
        let mount = format!("{letter_upper}:\\");
        let mount_w = to_wide(&mount);

        let drive_type = unsafe { GetDriveTypeW(PCWSTR(mount_w.as_ptr())) };
        if drive_type != DRIVE_FIXED && drive_type != DRIVE_REMOVABLE {
            continue;
        }

        let dev_path = format!(r"\\.\{letter_upper}:");
        let dev_path_w = to_wide(&dev_path);
        let handle = match unsafe {
            CreateFileW(
                PCWSTR(dev_path_w.as_ptr()),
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

        // Space for header + up to 16 extents (handles striped/spanned volumes cleanly).
        let buf_len = std::mem::size_of::<VOLUME_DISK_EXTENTS>()
            + 16 * std::mem::size_of::<DISK_EXTENT>();
        let mut buf = vec![0u8; buf_len];
        let mut returned: u32 = 0;

        let ok = unsafe {
            DeviceIoControl(
                handle.raw(),
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                None,
                0,
                Some(buf.as_mut_ptr().cast()),
                buf.len() as u32,
                Some(&mut returned),
                None,
            )
        };
        if ok.is_err() || (returned as usize) < std::mem::size_of::<VOLUME_DISK_EXTENTS>() {
            continue;
        }

        let extents_hdr = buf.as_ptr().cast::<VOLUME_DISK_EXTENTS>();
        let count = unsafe { (*extents_hdr).NumberOfDiskExtents as usize };
        let extents_off = std::mem::offset_of!(VOLUME_DISK_EXTENTS, Extents);
        let max_fit = (returned as usize)
            .saturating_sub(extents_off)
            / std::mem::size_of::<DISK_EXTENT>();
        let safe_count = count.min(max_fit);

        let extents_ptr =
            unsafe { std::ptr::addr_of!((*extents_hdr).Extents).cast::<DISK_EXTENT>() };
        let extents = unsafe { std::slice::from_raw_parts(extents_ptr, safe_count) };

        let vol_id = letter_lower.to_string();
        for ext in extents {
            let entry = disk_to_volumes.entry(ext.DiskNumber).or_default();
            if !entry.contains(&vol_id) {
                entry.push(vol_id.clone());
            }
        }
    }

    for vols in disk_to_volumes.values_mut() {
        vols.sort();
    }

    disk_to_volumes
}

/// Maps Win32 `STORAGE_BUS_TYPE` numeric codes from `STORAGE_ADAPTER_DESCRIPTOR::BusType`.
pub(crate) fn map_storage_bus_type(bus: u8) -> BusFamily {
    match bus {
        0x11 => BusFamily::nvme,               // BusTypeNvme
        0x0B | 0x03 | 0x02 => BusFamily::sata, // BusTypeSata | BusTypeAta | BusTypeAtapi
        0x07 => BusFamily::usb,                // BusTypeUsb
        0x08 | 0x01 | 0x0A => BusFamily::raid, // BusTypeRAID | BusTypeScsi | BusTypeSas
        0x0E..=0x10 => BusFamily::virtual_bus, // Virtual | FileBackedVirtual | Spaces
        _ => BusFamily::unknown,
    }
}
