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

const REAL_FS_TYPES: &[&str] = &[
    "ext4",
    "ext3",
    "ext2",
    "btrfs",
    "xfs",
    "zfs",
    "vfat",
    "exfat",
    "ntfs3",
    "ntfs",
    "fuseblk",
    "f2fs",
    "bcachefs",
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

fn resolve_block_info(source: &str, sys_block_root: &Path) -> (BusFamily, bool, String) {
    // Resolve /dev/mapper/* or /dev/disk/by-uuid/* symlinks if possible.
    let resolved_dev = if source.starts_with("/dev/") {
        fs::canonicalize(source)
            .ok()
            .and_then(|p| p.to_str().map(str::to_owned))
            .unwrap_or_else(|| source.to_owned())
    } else {
        source.to_owned()
    };

    let Some(base) = base_block_device_name(&resolved_dev) else {
        let bus = if source == "overlay" {
            BusFamily::virtual_bus
        } else {
            BusFamily::unknown
        };
        return (bus, false, source.to_owned());
    };

    let sys_dev_path = sys_block_root.join(&base);
    let canonical = fs::canonicalize(&sys_dev_path)
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned));
    let bus = infer_block_bus_from_sysfs_path(&base, canonical.as_deref());
    let removable = fs::read_to_string(sys_dev_path.join("removable"))
        .ok()
        .map(|s| s.trim() == "1")
        .unwrap_or(false);
    let label = fs::read_to_string(sys_dev_path.join("device").join("model"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or(base);

    (bus, removable, label)
}

/// Reads live Linux mounted storage volumes from `/proc/mounts`, `/sys/block`, and `df`/`stat`.
pub fn read_storage_volumes() -> Result<Vec<StorageVolume>, S2Error> {
    let mounts_raw = fs::read_to_string("/proc/mounts")
        .map_err(|e| S2Error::Adapter(format!("failed to read /proc/mounts: {e}")))?;
    let mounts = parse_proc_mounts(&mounts_raw);
    let df_sizes = query_df_pk();
    let sys_block = Path::new("/sys/block");

    let mut volumes = Vec::with_capacity(mounts.len());
    let mut used_ids = HashSet::new();

    for entry in mounts {
        let (total_mb, available_mb) = df_sizes
            .get(&entry.mount_point)
            .copied()
            .or_else(|| query_stat_f(&entry.mount_point))
            .unwrap_or((0, 0));

        let (bus, removable, label) = resolve_block_info(&entry.source, sys_block);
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
                Some("/sys/devices/pci0000:00/0000:00:14.0/usb2/2-1/2-1:1.0/host6/target6:0:0/6:0:0:0/block/sdb")
            ),
            BusFamily::usb
        );
        assert_eq!(
            infer_block_bus_from_sysfs_path(
                "sda",
                Some("/sys/devices/pci0000:00/0000:00:17.0/ata1/host0/target0:0:0/0:0:0:0/block/sda")
            ),
            BusFamily::sata
        );
        assert_eq!(
            infer_block_bus_from_sysfs_path("vda", Some("/sys/devices/pci0000:00/0000:00:04.0/virtio1/block/vda")),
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
        assert_eq!(volume_id_from_mount("/mnt/backup drive"), "mnt-backup-drive");
    }
}
