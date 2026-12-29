use crate::LinuxAdapter;
use crate::hostname::{detect_is_nixos, plan_linux_set_hostname, set_system_name_with_context};
use crate::identity::InitSystem;
use crate::probe::LinuxNamespaceProbe;
use s2_engine::MetaAdapter;
use s2_engine::S2Error;
use s2_spec::NamespaceAccess;
use serde_json::json;

#[test]
fn plan_linux_set_hostname_covers_systemd_openrc_runit_nixos_and_validation() {
    // 1. systemd
    let (backend, action, declarative) =
        plan_linux_set_hostname(InitSystem::Systemd, false, "old-box", "node-01");
    assert_eq!(backend, "linux/hostnamectl");
    assert_eq!(action, "hostnamectl set-hostname node-01");
    assert!(!declarative);

    // 2. OpenRC
    let (backend, action, declarative) =
        plan_linux_set_hostname(InitSystem::OpenRc, false, "old-box", "alpine-01");
    assert_eq!(backend, "linux/openrc-hostname");
    assert_eq!(
        action,
        "printf '%s\\n' alpine-01 > /etc/hostname && hostname -F /etc/hostname"
    );
    assert!(!declarative);

    // 3. runit
    let (backend, action, declarative) =
        plan_linux_set_hostname(InitSystem::Runit, false, "old-box", "void-01");
    assert_eq!(backend, "linux/runit-hostname");
    assert_eq!(
        action,
        "printf '%s\\n' void-01 > /etc/hostname && hostname void-01"
    );
    assert!(!declarative);

    // 4. fallback (Unknown init)
    let (backend, action, declarative) =
        plan_linux_set_hostname(InitSystem::Unknown, false, "old-box", "box-01");
    assert_eq!(backend, "linux/hostname");
    assert_eq!(
        action,
        "printf '%s\\n' box-01 > /etc/hostname && hostname box-01"
    );
    assert!(!declarative);

    // 5. NixOS declarative (takes precedence even under systemd!)
    let (backend, action, declarative) =
        plan_linux_set_hostname(InitSystem::Systemd, true, "nixos-old", "nixos-01");
    assert_eq!(backend, "linux/nixos-declarative");
    assert!(declarative);
    assert!(action.contains("networking.hostName = \"nixos-01\";"));
    assert!(action.contains("sudo nixos-rebuild switch"));

    // 6. Dry-run receipt (zero mutation)
    let dry = set_system_name_with_context(
        InitSystem::Systemd,
        false,
        "old-box",
        "old-box",
        &s2_engine::intent::HostName::parse(&["new-box".into()]).unwrap(),
        true,
    )
    .expect("dry-run receipt");
    assert_eq!(dry.namespace, "system.host.name");
    assert_eq!(dry.verb, "set");
    assert!(dry.dry_run);
    assert_eq!(dry.outcome, "planned_dry_run");
    assert_eq!(dry.backend, "linux/hostnamectl");
    assert!(dry.elevation_required);
    assert_eq!(dry.previous, Some(json!("old-box")));
    assert_eq!(dry.current, Some(json!("new-box")));
    assert_eq!(
        dry.native_action.as_deref(),
        Some("hostnamectl set-hostname new-box")
    );
    assert_eq!(dry.inspect_cmd.as_deref(), Some("s2 get system.host.name"));
    assert!(dry.message.contains("Discovery"));
    assert!(!dry.message.contains("restart"));

    let nix_plan = set_system_name_with_context(
        InitSystem::Systemd,
        true,
        "old-box",
        "old-box",
        &s2_engine::intent::HostName::parse(&["new-box".into()]).unwrap(),
        true,
    )
    .unwrap();
    assert!(nix_plan.message.contains("networking.hostName"));
    assert!(!nix_plan.message.contains("restart"));

    // 7. NixOS live mutation refuses honestly with declarative instructions
    let nix_err = set_system_name_with_context(
        InitSystem::Systemd,
        true,
        "nixos-old",
        "nixos-old",
        &s2_engine::intent::HostName::parse(&["nixos-01".into()]).unwrap(),
        false,
    )
    .expect_err("NixOS live mutation must fail honestly");
    match nix_err {
        S2Error::CapabilityUnavailable {
            namespace, reason, ..
        } => {
            assert_eq!(namespace, "system.host.name");
            assert!(reason.contains("networking.hostName = \"nixos-01\";"));
            assert!(reason.contains("sudo nixos-rebuild switch"));
        }
        other => panic!("expected CapabilityUnavailable for NixOS, got {other:?}"),
    }

    // 8. No-op detection when already equal
    let noop = set_system_name_with_context(
        InitSystem::Systemd,
        false,
        "same-box",
        "same-box",
        &s2_engine::intent::HostName::parse(&["same-box".into()]).unwrap(),
        false,
    )
    .expect("no-op receipt");
    assert!(!noop.dry_run);
    assert_eq!(noop.outcome, "no_op");

    for bad in ["bad;rm -rf /", "-bad", "bad-", "a.b", ""] {
        assert!(s2_engine::intent::HostName::parse(&[bad.into()]).is_err());
    }
    assert!(s2_engine::intent::HostName::parse(&["foo".into(), "bar".into()]).is_err());

    // 10. Adapter capability advertisement matches init system
    let sd_adapter = LinuxAdapter::with_namespace_probe(
        InitSystem::Systemd,
        LinuxNamespaceProbe::headless_stone(),
    );
    let sd_caps = sd_adapter.namespace_capabilities();
    let name_cap = sd_caps
        .iter()
        .find(|d| d.namespace == "system.host.name")
        .expect("system.host.name capability");
    assert_eq!(name_cap.monikers, "hostname");
    assert_eq!(name_cap.access, NamespaceAccess::Rw);
    assert!(name_cap.elevation_required);
    if !detect_is_nixos() {
        assert_eq!(name_cap.backend, "linux/hostnamectl");
    }
}
