//! Public entry-point checks. Parse actions without invoking any native operations.
use s2_engine::{S2Command, parse_command_str};
use s2_spec::{CapabilityPolicy, Catalog, NamespacePath, PolicyVerb, TrustRing, catalog::Shape};

#[test]
fn every_registered_shortcut_round_trips_through_the_public_parser() {
    for node in Catalog::nodes() {
        for (moniker, root) in Catalog::MODULES
            .iter()
            .flat_map(|m| m.monikers)
            .map(|m| (m.alias, m.canonical_prefix))
        {
            let Some(tail) = node.path.strip_prefix(root) else {
                continue;
            };
            if !tail.is_empty() && !tail.starts_with(['.', '/']) {
                continue;
            }
            let spelling = format!("{moniker}{tail}");
            let cmd = format!("describe {spelling}");
            let path = match parse_command_str(&cmd).unwrap() {
                S2Command::DescribeNamespace(path) => path,
                S2Command::DescribeDomain(id) => NamespacePath::parse(id.name()).unwrap(),
                _ => panic!("{cmd}"),
            };
            assert_eq!(path.canonical, node.path, "{cmd}");
            assert_eq!(Catalog::resolve(&path).unwrap().path, node.path, "{cmd}");
        }
    }
}

#[test]
fn verbs_match_the_manifest_without_starting_a_stream_or_performing_a_write() {
    for node in Catalog::nodes() {
        let target = node.path;
        match node.shape {
            Shape::Action => assert!(
                matches!(
                    parse_command_str(&format!("run {target} --dry-run")),
                    Ok(S2Command::NamespaceRun { dry_run: true, .. })
                ),
                "{target}"
            ),
            Shape::Control => assert!(
                matches!(
                    parse_command_str(&format!("set {target} example --dry-run")),
                    Ok(S2Command::NamespaceSet { dry_run: true, .. })
                ),
                "{target}"
            ),
            Shape::Stream => {
                let format = if target.ends_with(".samples") {
                    " as wav"
                } else {
                    ""
                };
                let parsed = parse_command_str(&format!("watch {target}{format}"));
                if target.ends_with(".samples") && !cfg!(feature = "media") {
                    assert!(parsed.is_err(), "{target}");
                } else {
                    assert!(matches!(parsed, Ok(S2Command::Watch(_))), "{target}");
                }
            }
            _ => {}
        }
    }
}

#[test]
fn normalized_policy_preserves_privacy_and_provider_restrictions() {
    let mut policy = CapabilityPolicy::default();
    policy.overrides.remove("system.audio.playback.samples");
    for (query, verb) in [
        ("recording.default", PolicyVerb::Read),
        ("recording/mic.volume", PolicyVerb::Read),
        ("recording[mic.1].spectrum", PolicyVerb::Stream),
        ("playback.samples", PolicyVerb::Stream),
        ("playback/dac.samples", PolicyVerb::Stream),
        ("display/mon-1.capture", PolicyVerb::Read),
        ("console/tty1.screen", PolicyVerb::Read),
        ("clipboard.content", PolicyVerb::Read),
    ] {
        let path = NamespacePath::parse(query).unwrap();
        assert_eq!(
            policy.effective_ceiling(&path.canonical, verb, false),
            TrustRing::Local,
            "{query}"
        );
    }
    policy
        .overrides
        .entry("system.service/k.restart".into())
        .or_default()
        .run = Some(TrustRing::Off);
    assert_eq!(
        policy.effective_ceiling(
            "system.service[demo.service].restart",
            PolicyVerb::Run,
            false
        ),
        TrustRing::Off
    );
}

#[test]
fn unattended_policy_requires_explicit_commit_and_a_writable_caller() {
    use s2_engine::power_policy::Request;
    for profile in ["awake", "restore"] {
        for (flag, dry) in [("", true), (" --dry-run", true), (" --apply", false)] {
            let text = format!("set power.policy {profile}{flag}");
            let S2Command::NamespaceSet {
                path,
                args,
                dry_run,
            } = parse_command_str(&text).unwrap()
            else {
                panic!("{text}")
            };
            assert_eq!(path.canonical, "system.power.policy");
            assert_eq!(dry_run, dry);
            assert!(Request::parse(&args, dry_run).is_ok());
            assert!(Request::parse(&args, !dry_run).is_err());
        }
    }
    assert!(parse_command_str("set power.policy awake --dry-run --apply").is_err());
    assert!(Request::parse(&["awake".into(), "--apply".into(), "--apply".into()], false).is_err());
    let p = CapabilityPolicy::default();
    assert_eq!(
        p.effective_ceiling("system.power.policy", PolicyVerb::Write, true),
        TrustRing::Off
    );
    assert_eq!(
        p.effective_ceiling("system.power.policy", PolicyVerb::Write, false),
        TrustRing::Local
    );
}
