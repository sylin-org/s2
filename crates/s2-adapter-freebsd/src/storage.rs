use crate::cmd::{CMD_TIMEOUT, run_cmd_capture};
use s2_engine::S2Error;
use s2_spec::{BusFamily, RawStorageVolumeAtom, StorageVolume};
use std::collections::{BTreeMap, HashMap, HashSet};

const MIB: u64 = 1024 * 1024;

const PSEUDO_FS_TYPES: &[&str] = &[
    "devfs",
    "fdescfs",
    "procfs",
    "linprocfs",
    "linsysfs",
    "tmpfs",
    "nullfs",
    "autofs",
    "ptyfs",
];

const REAL_FS_TYPES: &[&str] = &["zfs", "ufs", "msdosfs", "ext2fs", "ntfs", "exfat", "cd9660"];

/// Parsed row from `df -kT`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DfRow {
    pub filesystem_src: String,
    pub fs_type: String,
    pub blocks_1k: u64,
    pub used_1k: u64,
    pub avail_1k: u64,
    pub mount: String,
}

/// Exact byte-level pool accounting from `zpool list -Hp`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZpoolInfo {
    pub name: String,
    pub size_bytes: u64,
    pub alloc_bytes: u64,
    pub free_bytes: u64,
}

/// Physical disk metadata parsed from `geom disk list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeomDisk {
    pub name: String,
    pub mediasize_bytes: u64,
    pub descr: String,
    pub ident: String,
    pub rotation_rate: Option<u32>,
    pub bus: BusFamily,
}

/// Infers `BusFamily` from a FreeBSD GEOM disk device name and model description.
pub fn infer_geom_bus(name: &str, descr: &str) -> BusFamily {
    let low_name = name.trim().to_ascii_lowercase();
    let low_descr = descr.trim().to_ascii_lowercase();

    if low_name.starts_with("nda")
        || low_name.starts_with("nvd")
        || low_name.starts_with("nvme")
        || low_descr.contains("nvme")
    {
        BusFamily::nvme
    } else if low_name.starts_with("vtbd")
        || low_name.starts_with("xbd")
        || low_name.starts_with("md")
        || low_descr.contains("virtio")
        || low_descr.contains("qemu")
        || low_descr.contains("vmware")
    {
        BusFamily::virtual_bus
    } else if low_name.starts_with("da") || low_descr.contains("usb") {
        BusFamily::usb
    } else if low_name.starts_with("ada")
        || low_name.starts_with("cd")
        || low_descr.contains("sata")
        || low_descr.contains("ahci")
    {
        BusFamily::sata
    } else if low_name.starts_with("raid") || low_name.starts_with("graid") {
        BusFamily::raid
    } else {
        BusFamily::unknown
    }
}

/// Extracts the base GEOM disk name from a `/dev/...` device node (e.g. `/dev/ada0p2` -> `Some("ada0")`).
pub fn base_geom_disk_name(dev_source: &str) -> Option<String> {
    let stripped = dev_source.strip_prefix("/dev/")?;
    if stripped.is_empty() || stripped.contains('/') {
        return None;
    }
    for prefix in ["nda", "nvd", "ada", "vtbd", "xbd", "da", "mmcsd"] {
        if let Some(rest) = stripped.strip_prefix(prefix) {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                return Some(format!("{prefix}{digits}"));
            }
        }
    }
    None
}

/// Generates a clean deterministic S² storage volume ID from a mount point.
pub fn volume_id_from_mount(mount_point: &str) -> String {
    if mount_point == "/" {
        return "root".to_owned();
    }
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in mount_point.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_end_matches('-');
    if trimmed.is_empty() {
        "vol".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Parses FreeBSD `df -kT` output:
/// `Filesystem  Type  1024-blocks  Used  Avail  Capacity  Mounted on`
pub fn parse_df_kt(output: &str) -> Vec<DfRow> {
    let mut rows = Vec::new();
    for line in output.lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 7 {
            continue;
        }
        let Ok(blocks_1k) = parts[2].parse::<u64>() else {
            continue;
        };
        let Ok(used_1k) = parts[3].parse::<u64>() else {
            continue;
        };
        let Ok(avail_1k) = parts[4].parse::<u64>() else {
            continue;
        };
        let mount = parts[6..].join(" ");
        rows.push(DfRow {
            filesystem_src: parts[0].to_owned(),
            fs_type: parts[1].to_ascii_lowercase(),
            blocks_1k,
            used_1k,
            avail_1k,
            mount,
        });
    }
    rows
}

/// Parses `zpool list -Hp` tab-separated exact byte pool metrics.
pub fn parse_zpool_list_hp(output: &str) -> HashMap<String, ZpoolInfo> {
    let mut map = HashMap::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        let cols = if cols.len() >= 4 {
            cols
        } else {
            trimmed.split_whitespace().collect()
        };
        if cols.len() < 4 {
            continue;
        }
        let name = cols[0].trim();
        let Ok(size_bytes) = cols[1].trim().parse::<u64>() else {
            continue;
        };
        let Ok(alloc_bytes) = cols[2].trim().parse::<u64>() else {
            continue;
        };
        let Ok(free_bytes) = cols[3].trim().parse::<u64>() else {
            continue;
        };
        if !name.is_empty() {
            map.insert(
                name.to_owned(),
                ZpoolInfo {
                    name: name.to_owned(),
                    size_bytes,
                    alloc_bytes,
                    free_bytes,
                },
            );
        }
    }
    map
}

/// Parses `geom disk list` output into physical [`GeomDisk`] descriptors.
pub fn parse_geom_disk_list(output: &str) -> Vec<GeomDisk> {
    let mut disks = Vec::new();
    let mut cur_name: Option<String> = None;
    let mut cur_media: u64 = 0;
    let mut cur_descr = String::new();
    let mut cur_ident = String::new();
    let mut cur_rot: Option<u32> = None;

    let flush = |name: &mut Option<String>,
                 media: &mut u64,
                 descr: &mut String,
                 ident: &mut String,
                 rot: &mut Option<u32>,
                 out: &mut Vec<GeomDisk>| {
        if let Some(n) = name.take() {
            let clean_descr = if descr.trim().is_empty() {
                n.clone()
            } else {
                descr.trim().to_owned()
            };
            let bus = infer_geom_bus(&n, &clean_descr);
            out.push(GeomDisk {
                name: n,
                mediasize_bytes: *media,
                descr: clean_descr,
                ident: ident.trim().to_owned(),
                rotation_rate: *rot,
                bus,
            });
        }
        *media = 0;
        descr.clear();
        ident.clear();
        *rot = None;
    };

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("Geom name:") {
            flush(
                &mut cur_name,
                &mut cur_media,
                &mut cur_descr,
                &mut cur_ident,
                &mut cur_rot,
                &mut disks,
            );
            let name = rest.trim();
            if !name.is_empty() {
                cur_name = Some(name.to_owned());
            }
            continue;
        }
        if cur_name.is_none() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Mediasize:") {
            if let Some(bytes) = rest
                .split_whitespace()
                .next()
                .and_then(|tok| tok.parse::<u64>().ok())
            {
                cur_media = bytes;
            }
        } else if let Some(rest) = line.strip_prefix("descr:") {
            let val = rest.trim();
            if !val.is_empty() && val != "(null)" {
                cur_descr = val.to_owned();
            }
        } else if let Some(rest) = line.strip_prefix("ident:") {
            let val = rest.trim();
            if !val.is_empty() && val != "(null)" {
                cur_ident = val.to_owned();
            }
        } else if let Some(rest) = line.strip_prefix("rotationrate:") {
            cur_rot = rest.trim().parse::<u32>().ok();
        }
    }
    flush(
        &mut cur_name,
        &mut cur_media,
        &mut cur_descr,
        &mut cur_ident,
        &mut cur_rot,
        &mut disks,
    );

    disks
}

/// Synthesizes deduplicated FreeBSD [`StorageVolume`]s from `df -kT`, `zpool list -Hp`,
/// and `geom disk list`.
///
/// Multiple mounted ZFS datasets under the same pool (e.g. `zroot/*`) are collapsed into
/// ONE volume per pool with exact `zpool` capacity, physical disk model annotation, and
/// `vss_capable = true` (ZFS snapshots).
pub fn build_storage_volumes(
    df_rows: &[DfRow],
    zpools: &HashMap<String, ZpoolInfo>,
    disks: &[GeomDisk],
) -> Vec<StorageVolume> {
    let mut zfs_groups: BTreeMap<String, Vec<&DfRow>> = BTreeMap::new();
    let mut other_rows: Vec<&DfRow> = Vec::new();

    for row in df_rows {
        let fs = row.fs_type.as_str();
        if PSEUDO_FS_TYPES.contains(&fs) {
            continue;
        }
        if fs == "zfs" {
            let pool = row
                .filesystem_src
                .split('/')
                .next()
                .unwrap_or(&row.filesystem_src)
                .to_owned();
            zfs_groups.entry(pool).or_default().push(row);
        } else if REAL_FS_TYPES.contains(&fs) {
            other_rows.push(row);
        }
    }

    let disk_by_name: HashMap<&str, &GeomDisk> =
        disks.iter().map(|d| (d.name.as_str(), d)).collect();
    let primary_fixed_disk = disks
        .iter()
        .find(|d| d.bus != BusFamily::usb && d.bus != BusFamily::unknown)
        .or_else(|| disks.first());

    let mut volumes = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();

    let alloc_unique_id = |base: String, used: &mut HashSet<String>| -> String {
        if used.insert(base.clone()) {
            return base;
        }
        for idx in 2..1000 {
            let candidate = format!("{base}-{idx}");
            if used.insert(candidate.clone()) {
                return candidate;
            }
        }
        base
    };

    // 1. Emit ONE deduplicated volume per ZFS pool.
    for (pool_name, group) in zfs_groups {
        let primary = group.iter().copied().find(|r| r.mount == "/").or_else(|| {
            group.iter().copied().min_by(|a, b| {
                a.mount
                    .len()
                    .cmp(&b.mount.len())
                    .then_with(|| a.mount.cmp(&b.mount))
            })
        });
        let Some(rep) = primary else {
            continue;
        };

        let (total_mb, available_mb) = if let Some(zp) = zpools.get(&pool_name) {
            let total = zp.size_bytes / MIB;
            let avail = (zp.free_bytes / MIB).min(total);
            (total, avail)
        } else {
            let total = rep.blocks_1k / 1024;
            let avail = (rep.avail_1k / 1024).min(total);
            (total, avail)
        };

        let ds_count = group.len();
        let ds_word = if ds_count == 1 { "dataset" } else { "datasets" };
        let base_label = primary_fixed_disk
            .map(|d| d.descr.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&pool_name);
        let label = format!("{base_label} (zfs: {ds_count} {ds_word})");
        let bus = primary_fixed_disk.map_or(BusFamily::unknown, |d| d.bus);
        let removable = bus == BusFamily::usb;
        let base_id = if rep.mount == "/" {
            "root".to_owned()
        } else {
            volume_id_from_mount(&rep.mount)
        };
        let id = alloc_unique_id(base_id, &mut used_ids);

        let mut vol = StorageVolume::from_atom(RawStorageVolumeAtom {
            id,
            mount: rep.mount.clone(),
            label,
            filesystem: "zfs".to_owned(),
            bus,
            removable,
            readonly: false,
            total_mb,
            available_mb,
        });
        // ZFS supports native atomic snapshots (equivalent to VSS).
        vol.vss_capable = !vol.readonly;
        volumes.push(vol);
    }

    // 2. Emit non-ZFS real filesystems (`ufs`, `msdosfs`, `ext2fs`, `ntfs`, ...).
    for row in other_rows {
        let base_disk = base_geom_disk_name(&row.filesystem_src)
            .and_then(|name| disk_by_name.get(name.as_str()).copied());
        let (bus, label) = match base_disk {
            Some(d) => (d.bus, d.descr.clone()),
            None => (BusFamily::unknown, row.filesystem_src.clone()),
        };
        let removable = bus == BusFamily::usb || row.fs_type == "cd9660";
        let readonly = row.fs_type == "cd9660";
        let total_mb = row.blocks_1k / 1024;
        let available_mb = (row.avail_1k / 1024).min(total_mb);
        let id = alloc_unique_id(volume_id_from_mount(&row.mount), &mut used_ids);

        volumes.push(StorageVolume::from_atom(RawStorageVolumeAtom {
            id,
            mount: row.mount.clone(),
            label,
            filesystem: row.fs_type.clone(),
            bus,
            removable,
            readonly,
            total_mb,
            available_mb,
        }));
    }

    volumes.sort_by(|a, b| {
        (a.mount != "/")
            .cmp(&(b.mount != "/"))
            .then_with(|| a.mount.cmp(&b.mount))
            .then_with(|| a.id.cmp(&b.id))
    });
    volumes
}

pub(crate) fn query_geom_disks() -> Vec<GeomDisk> {
    run_cmd_capture("geom", &["disk", "list"], CMD_TIMEOUT)
        .ok()
        .filter(|o| o.success)
        .map(|o| parse_geom_disk_list(&o.stdout_string()))
        .unwrap_or_default()
}

/// Reads live FreeBSD storage volumes via `df -kT`, optional `zpool list -Hp`, and optional `geom disk list`.
pub fn read_storage_volumes() -> Result<Vec<StorageVolume>, S2Error> {
    let df_out = run_cmd_capture("df", &["-kT"], CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to execute `df -kT`: {e}")))?;
    if !df_out.success && df_out.stdout.is_empty() {
        return Err(S2Error::Adapter(format!(
            "`df -kT` failed: {}",
            df_out.stderr_string().trim()
        )));
    }
    let df_rows = parse_df_kt(&df_out.stdout_string());

    let zpools = run_cmd_capture("zpool", &["list", "-Hp"], CMD_TIMEOUT)
        .ok()
        .filter(|o| o.success)
        .map(|o| parse_zpool_list_hp(&o.stdout_string()))
        .unwrap_or_default();

    let disks = query_geom_disks();

    Ok(build_storage_volumes(&df_rows, &zpools, &disks))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREEBSD_DF_KT_12_ZFS_DATASETS: &str = "\
Filesystem             Type      1024-blocks    Used    Avail Capacity  Mounted on
zroot/ROOT/default     zfs          54341632 4521000 49820632     8%    /
devfs                  devfs               1       0        1     0%    /dev
/dev/gpt/efiboot0      msdosfs        262144    1400   260744     1%    /boot/efi
zroot/home             zfs          49820760     128 49820632     0%    /home
zroot/home/admin       zfs          49821656    1024 49820632     0%    /home/admin
zroot/tmp              zfs          49820728      96 49820632     0%    /tmp
zroot/usr/ports        zfs          49820728      96 49820632     0%    /usr/ports
zroot/usr/src          zfs          49820728      96 49820632     0%    /usr/src
zroot/var/audit        zfs          49820728      96 49820632     0%    /var/audit
zroot/var/crash        zfs          49820728      96 49820632     0%    /var/crash
zroot/var/log          zfs          49821120     488 49820632     0%    /var/log
zroot/var/mail         zfs          49820728      96 49820632     0%    /var/mail
zroot/var/tmp          zfs          49820728      96 49820632     0%    /var/tmp
zroot                  zfs          49820728      96 49820632     0%    /zroot
fdescfs                fdescfs             1       0        1     0%    /dev/fd
procfs                 procfs              8       0        8     0%    /proc
tmpfs                  tmpfs         1048576      12  1048564     0%    /tmp/run
";

    const FREEBSD_ZPOOL_LIST_HP: &str =
        "zroot\t55834574848\t4823449600\t51011125248\t-\t-\t4%\t8%\t1.00x\tONLINE\t-\n";

    const FREEBSD_GEOM_DISK_LIST: &str = "\
Geom name: ada0
Providers:
1. Name: ada0
   Mediasize: 64023257088 (60G)
   Sectorsize: 512
   Mode: r2w2e3
   descr: 64GB SATA Flash Drive
   ident: DEMO-SERIAL-0001
   rotationrate: 0
   fwsectors: 63
   fwheads: 16
";

    #[test]
    fn deduplicates_12_zfs_datasets_into_single_pool_with_vss_and_geom_label() {
        let df_rows = parse_df_kt(FREEBSD_DF_KT_12_ZFS_DATASETS);
        let zpools = parse_zpool_list_hp(FREEBSD_ZPOOL_LIST_HP);
        let disks = parse_geom_disk_list(FREEBSD_GEOM_DISK_LIST);

        assert_eq!(disks.len(), 1);
        assert_eq!(disks[0].name, "ada0");
        assert_eq!(disks[0].bus, BusFamily::sata);
        assert_eq!(disks[0].descr, "64GB SATA Flash Drive");

        let vols = build_storage_volumes(&df_rows, &zpools, &disks);
        // Should have exactly 2 volumes: deduplicated `zroot` at `/` + `/boot/efi` (msdosfs);
        // all pseudo-filesystems (`devfs`, `fdescfs`, `procfs`, `tmpfs`) skipped.
        assert_eq!(vols.len(), 2);

        let root = &vols[0];
        assert_eq!(root.id, "root");
        assert_eq!(root.mount, "/");
        assert_eq!(root.filesystem, "zfs");
        assert_eq!(root.bus, BusFamily::sata);
        assert_eq!(root.label, "64GB SATA Flash Drive (zfs: 12 datasets)");
        assert!(
            root.vss_capable,
            "ZFS pools must advertise vss_capable=true"
        );
        // Exact zpool size/free in MiB: 55834574848 / MiB = 53248, 51011125248 / MiB = 48648
        assert_eq!(root.total_mb, 53_248);
        assert_eq!(root.available_mb, 48_648);
        assert_eq!(root.used_mb, 4_600);

        let efi = &vols[1];
        assert_eq!(efi.id, "boot-efi");
        assert_eq!(efi.mount, "/boot/efi");
        assert_eq!(efi.filesystem, "msdosfs");
        assert!(!efi.vss_capable);
    }

    #[test]
    fn infers_geom_buses_for_nvme_sata_usb_and_virtual() {
        assert_eq!(
            infer_geom_bus("nda0", "Samsung SSD 980 PRO"),
            BusFamily::nvme
        );
        assert_eq!(infer_geom_bus("nvd0", "NVMe Namespace"), BusFamily::nvme);
        assert_eq!(
            infer_geom_bus("ada0", "64GB SATA Flash Drive"),
            BusFamily::sata
        );
        assert_eq!(infer_geom_bus("da0", "SanDisk Cruzer"), BusFamily::usb);
        assert_eq!(
            infer_geom_bus("vtbd0", "VirtIO Block Device"),
            BusFamily::virtual_bus
        );
    }
}
