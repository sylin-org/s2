use s2_engine::S2Error;
use s2_spec::{BusFamily, RawStorageVolumeAtom, StorageVolume};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountEntry {
    pub source: String,
    pub mount_point: String,
    pub fs_type: String,
    pub options: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeduplicatedMount {
    pub entry: MountEntry,
    pub mount_count: usize,
}

const REAL_FS_TYPES: &[&str] = &[
    "ext4", "ext3", "ext2", "btrfs", "xfs", "zfs", "vfat", "exfat", "ntfs3", "ntfs", "fuseblk",
    "f2fs", "bcachefs",
];

/// Decodes octal escape sequences used by `/proc/mounts` (e.g. `\040` -> `' '`).
pub fn unescape_proc_mount_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let d0 = bytes[i + 1];
            let d1 = bytes[i + 2];
            let d2 = bytes[i + 3];
            if (b'0'..=b'7').contains(&d0)
                && (b'0'..=b'7').contains(&d1)
                && (b'0'..=b'7').contains(&d2)
            {
                let val = ((d0 - b'0') << 6) | ((d1 - b'0') << 3) | (d2 - b'0');
                out.push(val);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses `/proc/mounts`, filtering out pseudo-filesystems while retaining real disks and root `overlay`.
pub fn parse_proc_mounts(content: &str) -> Vec<MountEntry> {
    let mut out = Vec::new();
    let mut seen_mounts = HashSet::new();

    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let (Some(src), Some(mp), Some(fs_type), Some(opts)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };

        let mount_point = unescape_proc_mount_path(mp);
        let fs_lower = fs_type.to_ascii_lowercase();
        let keep = REAL_FS_TYPES.contains(&fs_lower.as_str())
            || (fs_lower == "overlay" && mount_point == "/");
        if !keep {
            continue;
        }
        if !seen_mounts.insert(mount_point.clone()) {
            continue;
        }

        out.push(MountEntry {
            source: unescape_proc_mount_path(src),
            mount_point,
            fs_type: fs_type.to_owned(),
            options: opts.to_owned(),
        });
    }

    out
}

/// Extracts the base `/sys/block/<name>` identifier from a `/dev/...` device path.
pub fn base_block_device_name(dev_source: &str) -> Option<String> {
    let dev_name = dev_source.strip_prefix("/dev/")?;
    if dev_name.is_empty() || dev_name.contains('/') {
        // e.g. /dev/mapper/vg-root -> handled via symlink canonicalization on live host
        return None;
    }

    // NVMe / MMC / loop / md: strip trailing `p<digits>` (e.g. nvme0n1p2 -> nvme0n1)
    if dev_name.starts_with("nvme")
        || dev_name.starts_with("mmcblk")
        || dev_name.starts_with("md")
        || dev_name.starts_with("nbd")
    {
        if let Some(p_idx) = dev_name.rfind('p') {
            let suffix = &dev_name[p_idx + 1..];
            if !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()) {
                return Some(dev_name[..p_idx].to_owned());
            }
        }
        return Some(dev_name.to_owned());
    }

    // SCSI / SATA / VirtIO / Xen: strip trailing digits (e.g. sda1 -> sda, vda2 -> vda)
    if dev_name.starts_with("sd")
        || dev_name.starts_with("vd")
        || dev_name.starts_with("xvd")
        || dev_name.starts_with("hd")
    {
        let base = dev_name.trim_end_matches(|c: char| c.is_ascii_digit());
        if !base.is_empty() {
            return Some(base.to_owned());
        }
    }

    Some(dev_name.to_owned())
}

/// Infers `BusFamily` from a block device name and optional canonicalized `/sys/block/<dev>` path.
pub fn infer_block_bus_from_sysfs_path(
    block_name: &str,
    canonical_sysfs_path: Option<&str>,
) -> BusFamily {
    let path_lower = canonical_sysfs_path
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    if block_name.starts_with("nvme") || path_lower.contains("/nvme") {
        BusFamily::nvme
    } else if path_lower.contains("/usb") {
        BusFamily::usb
    } else if block_name.starts_with("vd")
        || block_name.starts_with("xvd")
        || path_lower.contains("/virtio")
        || path_lower.contains("/xen")
        || path_lower.contains("/virtual/")
    {
        BusFamily::virtual_bus
    } else if block_name.starts_with("md") || block_name.starts_with("dm-") {
        BusFamily::raid
    } else if path_lower.contains("/ata")
        || path_lower.contains("/sata")
        || path_lower.contains("/ahci")
        || path_lower.contains("/scsi")
        || block_name.starts_with("sd")
    {
        BusFamily::sata
    } else if path_lower.contains("/pci") {
        BusFamily::pci
    } else {
        BusFamily::unknown
    }
}

/// Generates a clean deterministic S² storage volume id from a Linux mount point.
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

pub fn is_readonly_mount(options: &str) -> bool {
    options.split(',').any(|opt| opt.trim() == "ro")
}

/// Parses `df -Pk` output into `mount_point -> (total_mb, available_mb)`.
/// Works with both GNU coreutils and BusyBox (Alpine Linux).
pub fn parse_df_pk_output(output: &str) -> HashMap<String, (u64, u64)> {
    let mut map = HashMap::new();
    for line in output.lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 6 {
            continue;
        }
        let Ok(total_kb) = parts[1].parse::<u64>() else {
            continue;
        };
        let Ok(avail_kb) = parts[3].parse::<u64>() else {
            continue;
        };
        let mount_point = parts[5..].join(" ");
        map.insert(mount_point, (total_kb / 1024, avail_kb / 1024));
    }
    map
}

/// Parses `stat -f -c "%S %b %a" <mount>` output into `(total_mb, available_mb)`.
pub fn parse_stat_f_output(output: &str) -> Option<(u64, u64)> {
    let mut parts = output.split_whitespace();
    let block_size = parts.next()?.parse::<u128>().ok()?;
    let blocks = parts.next()?.parse::<u128>().ok()?;
    let avail_blocks = parts.next()?.parse::<u128>().ok()?;
    const MIB: u128 = 1024 * 1024;
    let total_mb = (block_size.saturating_mul(blocks) / MIB) as u64;
    let available_mb = (block_size.saturating_mul(avail_blocks) / MIB) as u64;
    Some((total_mb, available_mb))
}

fn query_df_pk() -> HashMap<String, (u64, u64)> {
    Command::new("df")
        .arg("-Pk")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| parse_df_pk_output(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}

fn query_stat_f(mount_point: &str) -> Option<(u64, u64)> {
    let out = Command::new("stat")
        .args(["-f", "-c", "%S %b %a", mount_point])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_stat_f_output(&String::from_utf8_lossy(&out.stdout))
}

/// Canonicalizes `/dev/*` mount source symlinks (e.g. `/dev/mapper/*` -> `/dev/dm-0`),
/// falling back to the original source string if the path cannot be canonicalized.
pub fn canonical_mount_source(source: &str) -> String {
    if source.starts_with("/dev/") {
        fs::canonicalize(source)
            .ok()
            .and_then(|p| p.to_str().map(str::to_owned))
            .unwrap_or_else(|| source.to_owned())
    } else {
        source.to_owned()
    }
}

/// Deduplicates mounts sharing the same canonical backing block device (e.g. Btrfs subvolumes or
/// bind mounts on `/dev/sda2`), keeping `"/"` if present or otherwise the shortest mount path.
pub fn deduplicate_mounts(mounts: Vec<MountEntry>) -> Vec<DeduplicatedMount> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<MountEntry>> = HashMap::new();

    for entry in mounts {
        let key = canonical_mount_source(&entry.source);
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(entry);
    }

    let mut out = Vec::with_capacity(order.len());
    for key in order {
        let Some(mut group) = groups.remove(&key) else {
            continue;
        };
        let mount_count = group.len();
        group.sort_by(|a, b| {
            let a_root = a.mount_point == "/";
            let b_root = b.mount_point == "/";
            b_root
                .cmp(&a_root)
                .then_with(|| a.mount_point.len().cmp(&b.mount_point.len()))
                .then_with(|| a.mount_point.cmp(&b.mount_point))
        });
        let primary = group.into_iter().next().expect("non-empty mount group");
        out.push(DeduplicatedMount {
            entry: primary,
            mount_count,
        });
    }

    out
}

/// Formats a storage volume label, preserving multi-subvolume / multi-mount context when
/// multiple mounts share one backing device.
pub fn format_volume_label(base_label: &str, fs_type: &str, mount_count: usize) -> String {
    if mount_count <= 1 {
        return base_label.to_owned();
    }
    let fs_lower = fs_type.to_ascii_lowercase();
    let unit = if fs_lower == "btrfs" {
        "subvols"
    } else {
        "mounts"
    };
    format!("{base_label} ({fs_lower}: {mount_count} {unit})")
}

/// Recursively inspects `<sys_block_root>/<dev>/slaves/` (up to depth 4) when `dev_name` is a
/// device-mapper (`dm-*`) or software RAID (`md*`) device to resolve the underlying physical base
/// block device name (e.g. `dm-0` -> `nvme0n1p3` -> `nvme0n1`, `sda3` -> `sda`).
pub fn resolve_slave_block_device(sys_block_root: &Path, dev_name: &str) -> String {
    fn walk(sys_block_root: &Path, current: &str, depth: usize) -> String {
        if depth == 0 || !(current.starts_with("dm-") || current.starts_with("md")) {
            return current.to_owned();
        }

        let slaves_dir = sys_block_root.join(current).join("slaves");
        let Ok(entries) = fs::read_dir(&slaves_dir) else {
            return current.to_owned();
        };

        let mut slave_names: Vec<String> = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .collect();
        slave_names.sort();

        for raw_slave in slave_names {
            let base = base_block_device_name(&format!("/dev/{raw_slave}")).unwrap_or(raw_slave);
            if base == current {
                continue;
            }
            let resolved = walk(sys_block_root, &base, depth - 1);
            if !(resolved.starts_with("dm-") || resolved.starts_with("md")) {
                return resolved;
            }
        }

        current.to_owned()
    }

    walk(sys_block_root, dev_name, 4)
}

/// Resolves physical `(BusFamily, removable, label)` for a mount `source` against `sys_block_root`.
pub fn resolve_block_info(source: &str, sys_block_root: &Path) -> (BusFamily, bool, String) {
    let resolved_dev = canonical_mount_source(source);

    let Some(base) = base_block_device_name(&resolved_dev) else {
        let bus = if source == "overlay" {
            BusFamily::virtual_bus
        } else {
            BusFamily::unknown
        };
        return (bus, false, source.to_owned());
    };

    let physical = resolve_slave_block_device(sys_block_root, &base);
    let sys_dev_path = sys_block_root.join(&physical);
    let canonical = fs::canonicalize(&sys_dev_path)
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned));
    let bus = infer_block_bus_from_sysfs_path(&physical, canonical.as_deref());
    let removable = fs::read_to_string(sys_dev_path.join("removable"))
        .ok()
        .map(|s| s.trim() == "1")
        .unwrap_or(false);
    let label = fs::read_to_string(sys_dev_path.join("device").join("model"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or(physical);

    (bus, removable, label)
}

/// Reads live Linux mounted storage volumes from `/proc/mounts`, `/sys/block`, and `df`/`stat`.
pub fn read_storage_volumes() -> Result<Vec<StorageVolume>, S2Error> {
    let mounts_raw = fs::read_to_string("/proc/mounts")
        .map_err(|e| S2Error::Adapter(format!("failed to read /proc/mounts: {e}")))?;
    let mounts = deduplicate_mounts(parse_proc_mounts(&mounts_raw));
    let df_sizes = query_df_pk();
    let sys_block = Path::new("/sys/block");

    let mut volumes = Vec::with_capacity(mounts.len());
    let mut used_ids = HashSet::new();

    for dedup in mounts {
        let entry = dedup.entry;
        let (total_mb, available_mb) = df_sizes
            .get(&entry.mount_point)
            .copied()
            .or_else(|| query_stat_f(&entry.mount_point))
            .unwrap_or((0, 0));

        let (bus, removable, base_label) = resolve_block_info(&entry.source, sys_block);
        let label = format_volume_label(&base_label, &entry.fs_type, dedup.mount_count);
        let readonly = is_readonly_mount(&entry.options);

        let mut id = volume_id_from_mount(&entry.mount_point);
        if !used_ids.insert(id.clone()) {
            let mut n = 2usize;
            while !used_ids.insert(format!("{id}-{n}")) {
                n += 1;
            }
            id = format!("{id}-{n}");
        }

        volumes.push(StorageVolume::from_atom(RawStorageVolumeAtom {
            id,
            mount: entry.mount_point,
            label,
            filesystem: entry.fs_type,
            bus,
            removable,
            readonly,
            total_mb,
            available_mb,
        }));
    }

    Ok(volumes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_mounts_and_filters_pseudo_fs() {
        let mounts = "\
proc /proc proc rw,nosuid,nodev,noexec,relatime 0 0
sysfs /sys sysfs rw,nosuid,nodev,noexec,relatime 0 0
tmpfs /run tmpfs rw,nosuid,nodev,mode=755 0 0
cgroup2 /sys/fs/cgroup cgroup2 rw,nosuid,nodev,noexec,relatime 0 0
/dev/nvme0n1p2 / btrfs rw,noatime,compress=zstd:3,ssd 0 0
/dev/nvme0n1p1 /boot/efi vfat rw,relatime,fmask=0077,dmask=0077 0 0
/dev/sda1 /mnt/backup\\040drive ext4 ro,relatime 0 0
overlay /var/lib/docker/overlay2/abc/merged overlay rw 0 0
";
        let entries = parse_proc_mounts(mounts);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].mount_point, "/");
        assert_eq!(entries[0].fs_type, "btrfs");
        assert!(!is_readonly_mount(&entries[0].options));
        assert_eq!(entries[1].mount_point, "/boot/efi");
        assert_eq!(entries[2].mount_point, "/mnt/backup drive");
        assert!(is_readonly_mount(&entries[2].options));

        // Root overlay (e.g. Alpine diskless / container root) is preserved
        let overlay_root = "overlay / overlay rw,lowerdir=/ro,upperdir=/rw 0 0\n";
        let ov = parse_proc_mounts(overlay_root);
        assert_eq!(ov.len(), 1);
        assert_eq!(ov[0].fs_type, "overlay");
    }

    #[test]
    fn extracts_base_block_device_and_bus_family() {
        assert_eq!(
            base_block_device_name("/dev/nvme0n1p2").as_deref(),
            Some("nvme0n1")
        );
        assert_eq!(base_block_device_name("/dev/sda1").as_deref(), Some("sda"));
        assert_eq!(base_block_device_name("/dev/vda2").as_deref(), Some("vda"));
        assert_eq!(
            base_block_device_name("/dev/mmcblk0p1").as_deref(),
            Some("mmcblk0")
        );

        assert_eq!(
            infer_block_bus_from_sysfs_path(
                "nvme0n1",
                Some("/sys/devices/pci0000:00/0000:00:01.1/0000:01:00.0/nvme/nvme0/nvme0n1")
            ),
            BusFamily::nvme
        );
        assert_eq!(
            infer_block_bus_from_sysfs_path(
                "sdb",
                Some(
                    "/sys/devices/pci0000:00/0000:00:14.0/usb2/2-1/2-1:1.0/host6/target6:0:0/6:0:0:0/block/sdb"
                )
            ),
            BusFamily::usb
        );
        assert_eq!(
            infer_block_bus_from_sysfs_path(
                "sda",
                Some(
                    "/sys/devices/pci0000:00/0000:00:17.0/ata1/host0/target0:0:0/0:0:0:0/block/sda"
                )
            ),
            BusFamily::sata
        );
        assert_eq!(
            infer_block_bus_from_sysfs_path(
                "vda",
                Some("/sys/devices/pci0000:00/0000:00:04.0/virtio1/block/vda")
            ),
            BusFamily::virtual_bus
        );
    }

    #[test]
    fn parses_df_pk_and_stat_f_capacity() {
        let df_out = "\
Filesystem     1024-blocks      Used Available Capacity Mounted on
/dev/nvme0n1p2  1048576000 419430400 629145600      40% /
/dev/nvme0n1p1      524288    102400    421888      20% /boot/efi
";
        let parsed = parse_df_pk_output(df_out);
        assert_eq!(parsed.get("/"), Some(&(1_024_000, 614_400)));
        assert_eq!(parsed.get("/boot/efi"), Some(&(512, 412)));

        // 4096-byte blocks * 26214400 blocks = 102400 MiB total; 13107200 avail = 51200 MiB avail
        let stat_res = parse_stat_f_output("4096 26214400 13107200\n");
        assert_eq!(stat_res, Some((102_400, 51_200)));

        assert_eq!(volume_id_from_mount("/"), "root");
        assert_eq!(volume_id_from_mount("/boot/efi"), "boot-efi");
        assert_eq!(
            volume_id_from_mount("/mnt/backup drive"),
            "mnt-backup-drive"
        );
    }

    #[test]
    fn deduplicates_btrfs_subvolumes_sharing_same_block_device() {
        let mounts = "\
/dev/sda2 / btrfs rw,noatime,compress=zstd:3,subvol=/@ 0 0
/dev/sda2 /root btrfs rw,noatime,compress=zstd:3,subvol=/@root 0 0
/dev/sda2 /home btrfs rw,noatime,compress=zstd:3,subvol=/@home 0 0
/dev/sda2 /srv btrfs rw,noatime,compress=zstd:3,subvol=/@srv 0 0
/dev/sda2 /var/cache btrfs rw,noatime,compress=zstd:3,subvol=/@cache 0 0
/dev/sda2 /var/log btrfs rw,noatime,compress=zstd:3,subvol=/@log 0 0
/dev/sda2 /var/tmp btrfs rw,noatime,compress=zstd:3,subvol=/@tmp 0 0
/dev/sda1 /boot/efi vfat rw,relatime 0 0
/dev/sdb1 /mnt/data/archive ext4 rw,relatime 0 0
/dev/sdb1 /mnt/data ext4 rw,relatime 0 0
";
        let parsed = parse_proc_mounts(mounts);
        assert_eq!(parsed.len(), 10);

        let deduped = deduplicate_mounts(parsed);
        assert_eq!(deduped.len(), 3);

        // 7 Btrfs subvolumes on /dev/sda2 collapse to a single "/" volume without 7x inflation.
        assert_eq!(deduped[0].entry.source, "/dev/sda2");
        assert_eq!(deduped[0].entry.mount_point, "/");
        assert_eq!(deduped[0].mount_count, 7);
        assert_eq!(
            format_volume_label(
                "Samsung SSD 870 EVO",
                &deduped[0].entry.fs_type,
                deduped[0].mount_count
            ),
            "Samsung SSD 870 EVO (btrfs: 7 subvols)"
        );

        // Distinct partition /dev/sda1 remains unaffected.
        assert_eq!(deduped[1].entry.source, "/dev/sda1");
        assert_eq!(deduped[1].entry.mount_point, "/boot/efi");
        assert_eq!(deduped[1].mount_count, 1);
        assert_eq!(
            format_volume_label(
                "Samsung SSD 870 EVO",
                &deduped[1].entry.fs_type,
                deduped[1].mount_count
            ),
            "Samsung SSD 870 EVO"
        );

        // Bind-mounted ext4 without "/" keeps the shortest mount path.
        assert_eq!(deduped[2].entry.source, "/dev/sdb1");
        assert_eq!(deduped[2].entry.mount_point, "/mnt/data");
        assert_eq!(deduped[2].mount_count, 2);
        assert_eq!(
            format_volume_label(
                "WDC WD20EZBX",
                &deduped[2].entry.fs_type,
                deduped[2].mount_count
            ),
            "WDC WD20EZBX (ext4: 2 mounts)"
        );
    }

    #[test]
    fn resolves_lvm_dm_slaves_to_physical_nvme_and_sata_devices() {
        let root = crate::test_support::unique_path("linux-lvm-slave-test");

        // Single-hop LVM: dm-0 -> slaves/nvme0n1p3 -> nvme0n1 (CT500P5PSSD8)
        fs::create_dir_all(root.join("dm-0/slaves/nvme0n1p3")).expect("mkdir dm-0");
        fs::create_dir_all(root.join("nvme0n1/device")).expect("mkdir nvme0n1");
        fs::write(root.join("nvme0n1/device/model"), "CT500P5PSSD8\n").expect("write model");
        fs::write(root.join("nvme0n1/removable"), "0\n").expect("write removable");

        // Multi-hop LUKS + LVM: dm-2 -> slaves/dm-1 -> slaves/sda3 -> sda (64GB SATA Flash)
        fs::create_dir_all(root.join("dm-2/slaves/dm-1")).expect("mkdir dm-2");
        fs::create_dir_all(root.join("dm-1/slaves/sda3")).expect("mkdir dm-1");
        fs::create_dir_all(root.join("sda/device")).expect("mkdir sda");
        fs::write(root.join("sda/device/model"), "64GB SATA Flash\n").expect("write model");
        fs::write(root.join("sda/removable"), "0\n").expect("write removable");

        // Depth-bounded cycle guard: dm-8 -> dm-9 -> dm-8
        fs::create_dir_all(root.join("dm-8/slaves/dm-9")).expect("mkdir dm-8");
        fs::create_dir_all(root.join("dm-9/slaves/dm-8")).expect("mkdir dm-9");

        assert_eq!(resolve_slave_block_device(&root, "dm-0"), "nvme0n1");
        let (nvme_bus, nvme_rem, nvme_label) = resolve_block_info("/dev/dm-0", &root);
        assert_eq!(nvme_bus, BusFamily::nvme);
        assert!(!nvme_rem);
        assert_eq!(nvme_label, "CT500P5PSSD8");

        assert_eq!(resolve_slave_block_device(&root, "dm-2"), "sda");
        let (sata_bus, sata_rem, sata_label) = resolve_block_info("/dev/dm-2", &root);
        assert_eq!(sata_bus, BusFamily::sata);
        assert!(!sata_rem);
        assert_eq!(sata_label, "64GB SATA Flash");

        // Cycle terminates cleanly at depth bound without panicking.
        assert_eq!(resolve_slave_block_device(&root, "dm-8"), "dm-8");

        // Physical devices pass through untouched.
        assert_eq!(resolve_slave_block_device(&root, "nvme0n1"), "nvme0n1");

        let _ = fs::remove_dir_all(&root);
    }
}
