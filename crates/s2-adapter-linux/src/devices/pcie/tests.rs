use super::*;
use std::fs;

fn link(speed: &str, width: &str) -> Option<Link> {
    Link::parse(Some(speed), Some(width))
}

#[test]
fn advertised_width_and_idle_state_are_not_proof_of_loss() {
    let ep = link("16.0", "16");
    let port = link("8.0", "16");
    let idle = assess(link("2.5", "8"), ep, port, None, Activity::Idle);
    assert_eq!(idle.speed_mbps, Some(16_000));
    assert_eq!(idle.max_mbps, Some(128_000));
    assert!(!idle.bottlenecked);
    let detail = idle.detail.unwrap();
    for field in [
        "Gen1 x8",
        "endpoint Gen4 x16",
        "port Gen3 x16",
        "lane wiring unverified",
        "idle sample",
    ] {
        assert!(detail.contains(field), "{detail}");
    }
    let loaded = assess(link("8", "8"), ep, port, None, Activity::Busy);
    assert_eq!(loaded.speed_mbps, Some(64_000));
    assert!(!loaded.bottlenecked);
    assert!(loaded.detail.unwrap().contains("lane wiring unverified"));
    // A link below the shared generation under load is independently actionable.
    assert!(assess(link("5", "8"), ep, port, None, Activity::Busy).bottlenecked);
    assert!(!assess(link("5", "8"), ep, port, None, Activity::Unknown).bottlenecked);
    assert!(!assess(link("5", "8"), ep, None, None, Activity::Busy).bottlenecked);
}

#[test]
fn intersect_each_dimension_before_computing_bandwidth() {
    // Both advertise 128 Gbps but can only negotiate Gen3 x8 together.
    let ep = link("16", "8");
    let port = link("8", "16");
    let full = assess(link("8", "8"), ep, port, None, Activity::Busy);
    assert_eq!(full.max_mbps, Some(64_000));
    assert!(!full.bottlenecked);
    let swapped = assess(link("8", "8"), port, ep, None, Activity::Fixed);
    assert_eq!(swapped.max_mbps, full.max_mbps);
    assert!(!swapped.bottlenecked);
    let bad = assess(link("16", "8"), ep, port, None, Activity::Busy);
    assert_eq!(bad.max_mbps, None);
    assert!(!bad.bottlenecked);
}

#[test]
fn malformed_or_incomplete_evidence_stays_unknown() {
    for bad in ["", "Unknown speed", "0", "2.6", "NaN", "9999"] {
        assert!(link(bad, "8").is_none());
    }
    for bad in ["0", "-1", "3", "255", "unknown", ""] {
        assert!(link("8", bad).is_none());
    }
    let partial = parse_pcie_link(Some("8 GT/s PCIe"), Some("16 GT/s PCIe"), Some("4"), None);
    assert_eq!(partial.speed_mbps, Some(32_000));
    assert_eq!(partial.max_mbps, None);
    assert!(!partial.bottlenecked);
    assert_eq!(
        observe(Path::new("missing-pci-test-path"), true, None),
        PcieLinkInfo::default()
    );
}

fn endpoint(parent: &Path, name: &str, speed: &str, width: &str) -> std::path::PathBuf {
    let dir = parent.join(name);
    fs::create_dir_all(&dir).unwrap();
    for (k, v) in [
        ("current_link_speed", speed),
        ("current_link_width", width),
        ("max_link_speed", "16.0 GT/s PCIe"),
        ("max_link_width", "16"),
    ] {
        fs::write(dir.join(k), v).unwrap();
    }
    dir
}

#[test]
fn independent_accelerators_use_only_their_own_port_power_and_firmware() {
    let root = crate::test_support::unique_path("pci-ports");
    let a = root.join("port-a");
    let b = root.join("port-b");
    for (port, max) in [(&a, "8"), (&b, "16")] {
        fs::create_dir_all(port).unwrap();
        fs::write(port.join("class"), "0x060400\n").unwrap();
        fs::write(port.join("max_link_speed"), max).unwrap();
        fs::write(port.join("max_link_width"), "16").unwrap();
    }
    let gpu = endpoint(&a, "gpu", "8", "8");
    let npu = endpoint(&b, "npu", "8", "8");
    fs::create_dir_all(gpu.join("of_node")).unwrap();
    fs::write(gpu.join("of_node/num-lanes"), 8u32.to_be_bytes()).unwrap();
    let x = observe(&gpu, true, Some(99));
    assert_eq!(x.max_mbps, Some(64_000));
    assert!(!x.bottlenecked);
    fs::write(gpu.join("current_link_width"), "4").unwrap();
    assert!(observe(&gpu, true, Some(94)).bottlenecked);
    assert!(!observe(&gpu, true, Some(0)).bottlenecked);
    fs::write(gpu.join("of_node/num-lanes"), [0, 8]).unwrap();
    assert!(!observe(&gpu, true, Some(94)).bottlenecked);
    fs::create_dir_all(npu.join("power")).unwrap();
    fs::write(npu.join("power/runtime_status"), "active").unwrap();
    assert!(!observe(&npu, true, None).bottlenecked);
    fs::write(npu.join("gpu_busy_percent"), "88").unwrap();
    let y = observe(&npu, true, None);
    assert_eq!(y.max_mbps, Some(256_000));
    assert!(y.bottlenecked);
    fs::write(npu.join("power/runtime_status"), "suspended").unwrap();
    assert!(!observe(&npu, true, None).bottlenecked);
    fs::remove_dir_all(root).unwrap();
}
