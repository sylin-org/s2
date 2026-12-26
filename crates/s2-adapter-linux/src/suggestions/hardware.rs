//! Optional diagnostics based only on local kernel evidence. No device opens,
//! probes that wake drives, package database refreshes or tuning actions.
use crate::command::command_in_path;
use s2_spec::{PackageManagerInfo, PackageSuggestion};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Default)]
struct Hardware {
    render: bool,
    i965: bool,
    ihd: bool,
    sensors: bool,
    ata: bool,
    nvme: bool,
    power: bool,
    wired: bool,
}

fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
}

fn numbered(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn is_sensor(name: &str) -> bool {
    name.strip_suffix("_input").is_some_and(|stem| {
        ["temp", "fan", "in", "power", "curr", "energy", "humidity"]
            .iter()
            .any(|p| numbered(stem, p))
    })
}

fn value(path: PathBuf) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

impl Hardware {
    fn observe(root: &Path) -> Self {
        let sys = root.join("sys");
        let mut h = Self::default();
        for node in entries(&sys.join("class/drm")) {
            let Some(name) = node.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !numbered(name, "renderD") || !root.join("dev/dri").join(name).exists() {
                continue;
            }
            let vendor = value(node.join("device/vendor"));
            if !matches!(vendor.as_str(), "0x8086" | "0x1002") {
                continue;
            }
            h.render = true;
            if vendor != "0x8086" {
                continue;
            }
            // Narrow positive matches from i915_pciids.h and Intel's i965_pciids.h.
            // Leave unknown generations at inspection only.
            match value(node.join("device/device")).as_str() {
                // Ivy Bridge, Haswell GT2, Cherryview
                "0x0152" | "0x0156" | "0x0162" | "0x0166" | "0x0412" | "0x0416" | "0x22b0"
                | "0x22b1" | "0x22b2" | "0x22b3" => h.i965 = true,
                // Gemini Lake, Alder Lake S
                "0x3184" | "0x3185" | "0x4680" | "0x4682" | "0x4688" | "0x468a" | "0x468b" => {
                    h.ihd = true
                }
                _ => {}
            }
        }
        h.sensors = entries(&sys.join("class/hwmon")).any(|chip| {
            entries(&chip).any(|file| {
                file.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(is_sensor)
            })
        });
        for disk in entries(&sys.join("block")) {
            let Some(name) = disk.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !root.join("dev").join(name).exists() || value(disk.join("removable")) != "0" {
                continue;
            }
            let Ok(path) = disk.join("device").canonicalize() else {
                continue;
            };
            let has_bus = |prefix| {
                path.iter()
                    .filter_map(|n| n.to_str())
                    .any(|n| numbered(n, prefix))
            };
            if has_bus("usb") || has_bus("virtio") || path.iter().any(|n| n == "virtual") {
                continue;
            }
            h.ata |= name.starts_with("sd") && has_bus("ata");
            h.nvme |= name.starts_with("nvme")
                && has_bus("nvme")
                && value(disk.join("device/transport")) == "pcie";
        }
        h.wired = entries(&sys.join("class/net")).any(|dir| crate::power::wired_device(&dir));
        h.power = entries(&sys.join("class/powercap")).any(|zone| zone.join("energy_uj").is_file())
            || entries(&sys.join("class/power_supply")).any(|s| {
                value(s.join("type")) == "Battery"
                    && value(s.join("scope")) != "Device"
                    && value(s.join("present")) != "0"
            });
        h
    }
}

fn has_driver(file: &str) -> bool {
    [
        "/usr/lib/dri",
        "/usr/lib64/dri",
        "/usr/lib/x86_64-linux-gnu/dri",
        "/usr/lib/i386-linux-gnu/dri",
        "/usr/local/lib/dri",
        "/run/opengl-driver/lib/dri",
    ]
    .iter()
    .any(|dir| Path::new(dir).join(file).is_file())
        || std::env::var_os("LIBVA_DRIVERS_PATH")
            .is_some_and(|paths| std::env::split_paths(&paths).any(|p| p.join(file).is_file()))
}

fn recommend(
    manager: &PackageManagerInfo,
    h: &Hardware,
    has: impl Fn(&str) -> bool,
) -> Vec<PackageSuggestion> {
    let backend = manager.name.as_str();
    if !matches!(
        backend,
        "apt" | "pacman" | "apk" | "xbps" | "rpm-ostree" | "nix"
    ) {
        return Vec::new();
    }
    let mut rows = Vec::new();
    let mut add =
        |id: &str, name: &str, helper: &str, category: &str, capability: &str, reason: &str| {
            if has(helper) {
                return;
            }
            rows.push(PackageSuggestion {
                id: id.into(),
                name: name.into(),
                manager: backend.into(),
                category: category.into(),
                capability: capability.into(),
                benefit: if helper.ends_with(".so") {
                    "accelerate"
                } else {
                    "extend"
                }
                .into(),
                helper: helper.into(),
                reason: reason.into(),
                installable: manager.supports_install_remove,
            });
        };
    if h.render {
        if matches!(backend, "apt" | "apk" | "pacman")
            && cfg!(any(target_arch = "x86_64", target_arch = "x86"))
        {
            if h.i965 {
                add(
                    "video-intel-i965",
                    if backend == "apt" {
                        "i965-va-driver"
                    } else {
                        "libva-intel-driver"
                    },
                    "i965_drv_video.so",
                    "acceleration",
                    "devices",
                    "A supported older Intel GPU is present. Add the i965 VA-API driver for compatible video workloads. Codec support varies.",
                );
            }
            if h.ihd && cfg!(target_arch = "x86_64") {
                add(
                    "video-intel-ihd",
                    if backend == "apt" {
                        "intel-media-va-driver"
                    } else {
                        "intel-media-driver"
                    },
                    "iHD_drv_video.so",
                    "acceleration",
                    "devices",
                    "A supported Intel GPU is present. Add the iHD VA-API driver for compatible video workloads. Codec support varies.",
                );
            }
        }
        add(
            "video-profiles",
            if backend == "apt" {
                "vainfo"
            } else {
                "libva-utils"
            },
            "vainfo",
            "acceleration",
            "devices",
            "A GPU render node is present. Inspect available VA-API video profiles and driver support.",
        );
    }
    if h.sensors {
        add(
            "hardware-sensors",
            if matches!(backend, "apt" | "apk") {
                "lm-sensors"
            } else {
                "lm_sensors"
            },
            "sensors",
            "sensors",
            "devices",
            "The kernel exposes hardware monitor inputs. Read the available sensor values with sensors.",
        );
    }
    if h.ata {
        add(
            "disk-health",
            "smartmontools",
            "smartctl",
            "storage",
            "storage",
            "An internal ATA disk is present. Inspect SMART health and error logs. The package may also provide a monitoring service.",
        );
    }
    if h.nvme {
        add(
            "nvme-health",
            "nvme-cli",
            "nvme",
            "storage",
            "storage",
            "A PCIe NVMe drive is present. Inspect controller health, wear and error logs.",
        );
    }
    if h.wired {
        add(
            "power-wol",
            "ethtool",
            "ethtool",
            "power",
            "system.power.wake_on_lan.inventory",
            "A wired adapter is present. Read driver support and current magic-packet wake settings without changing them.",
        );
    }
    if h.power {
        add(
            "power-analysis",
            "powertop",
            "powertop",
            "power",
            "system.power",
            "The kernel exposes energy counters or a system battery. Inspect power use and wakeups with PowerTOP. S² does not apply tuning.",
        );
    }
    rows
}

pub(super) fn collect(manager: &PackageManagerInfo) -> Vec<PackageSuggestion> {
    recommend(manager, &Hardware::observe(Path::new("/")), |helper| {
        if helper == "ethtool" {
            return crate::power::ethtool_command().is_some();
        }
        if helper.ends_with(".so") {
            return has_driver(helper);
        }
        command_in_path(helper)
            || ["/usr/sbin", "/sbin", "/usr/local/sbin"]
                .iter()
                .any(|d| Path::new(d).join(helper).is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::{PackageProbeSignals, detect_package_managers_from_signals};

    fn apt() -> PackageManagerInfo {
        detect_package_managers_from_signals(&PackageProbeSignals {
            has_apt: true,
            ..Default::default()
        })
        .remove(0)
    }

    #[test]
    fn hardware_catalog_respects_backends_presence_and_declarative_management() {
        let mut manager = apt();
        let h = Hardware {
            render: true,
            sensors: true,
            ata: true,
            nvme: true,
            power: true,
            wired: true,
            ..Default::default()
        };
        let rows = recommend(&manager, &h, |_| false);
        assert_eq!(
            rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
            [
                "vainfo",
                "lm-sensors",
                "smartmontools",
                "nvme-cli",
                "ethtool",
                "powertop"
            ]
        );
        assert!(recommend(&manager, &h, |_| true).is_empty());
        assert!(recommend(&manager, &Hardware::default(), |_| false).is_empty());
        for backend in ["pacman", "apk", "xbps", "rpm-ostree", "nix"] {
            manager.name = backend.into();
            manager.supports_install_remove = backend != "nix";
            let rows = recommend(&manager, &h, |helper| helper == "smartctl");
            assert_eq!(rows.len(), 5);
            assert_eq!(rows[3].id, "power-wol");
            assert_eq!(rows[0].name, "libva-utils");
            assert_eq!(
                rows[1].name,
                if backend == "apk" {
                    "lm-sensors"
                } else {
                    "lm_sensors"
                }
            );
            assert!(rows.iter().all(|row| row.installable == (backend != "nix")));
        }
        manager.name = "flatpak".into();
        assert!(recommend(&manager, &h, |_| false).is_empty());
    }

    #[test]
    fn sysfs_evidence_filters_missing_nodes_accessory_batteries_and_unsupported_storage() {
        let root = std::env::temp_dir().join(format!(
            "s2-hardware-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let write = |name: &str, data: &str| {
            let file = root.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, data).unwrap();
        };
        write("sys/class/drm/renderD128/device/vendor", "0x8086\n");
        write("sys/class/drm/renderD128/device/device", "0x22b0\n");
        write("sys/class/power_supply/mouse/type", "Battery");
        write("sys/class/power_supply/mouse/scope", "Device");
        write("sys/class/hwmon/hwmon0/temp1_label", "cpu");
        for disk in ["mmcblk0", "sda", "nvme0n1"] {
            write(&format!("dev/{disk}"), "");
            write(&format!("sys/block/{disk}/removable"), "0");
            write(&format!("sys/block/{disk}/device/transport"), "tcp");
        }
        assert!(recommend(&apt(), &Hardware::observe(&root), |_| false).is_empty());
        write("dev/dri/renderD128", "");
        write("sys/class/hwmon/hwmon0/temp1_input", "57000");
        write("sys/class/powercap/rapl0/energy_uj", "0");
        let h = Hardware::observe(&root);
        assert!(h.render && h.i965 && !h.ihd && h.sensors && h.power);
        assert!(!h.nvme && !h.ata);
        write("sys/class/drm/renderD128/device/device", "0x3184");
        let h = Hardware::observe(&root);
        assert!(h.ihd && !h.i965);
        assert!(
            !recommend(&apt(), &h, |f| f == "iHD_drv_video.so")
                .iter()
                .any(|r| r.benefit == "accelerate")
        );
        write("sys/class/drm/renderD128/device/device", "0xffff");
        let h = Hardware::observe(&root);
        assert!(h.render && !h.i965 && !h.ihd);
        for name in ["wlan0", "veth0", "-s", "lo"] {
            write(&format!("sys/class/net/{name}/type"), "1");
            if name != "veth0" {
                write(&format!("sys/class/net/{name}/device/vendor"), "1");
            }
        }
        write("sys/class/net/wlan0/phy80211/index", "0");
        assert!(!Hardware::observe(&root).wired);
        write("sys/class/net/eth0/type", "1");
        write("sys/class/net/eth0/device/vendor", "1");
        assert!(Hardware::observe(&root).wired);
        fs::remove_dir_all(root).unwrap();
    }
}
