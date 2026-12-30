//! Architectural contracts checked through the public catalog and engine.
#![forbid(unsafe_code)]

use s2_engine::{
    FixtureAdapter, FixtureFleetProvider, S2Engine, S2Error, S2Response, parse_command_str,
};
use s2_spec::{
    CapabilityPolicy, Catalog, NamespacePath, NamespaceSensitivity, PolicyPosture, PolicyVerb,
    TrustRing, catalog::Shape,
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned()
}

#[test]
fn contexts_own_unique_typed_paths_and_policy_keys() {
    let names = Catalog::MODULES
        .iter()
        .map(|m| m.name)
        .collect::<BTreeSet<_>>();
    assert_eq!(
        names,
        BTreeSet::from([
            "host", "compute", "storage", "device", "runtime", "network", "power", "packages",
            "desktop", "meta"
        ])
    );
    assert_eq!(names.len(), Catalog::MODULES.len());
    let mut paths = BTreeSet::new();
    for module in Catalog::MODULES {
        assert!(!module.nodes.is_empty());
        for n in module.nodes {
            let key = n.path;
            assert!(paths.insert(key), "{key}");
            let suffix = key.strip_prefix("system.").expect("canonical root");
            assert!(
                suffix.split(['.', '/']).all(|p| !p.is_empty()
                    && p.bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')),
                "{key}"
            );
            assert_eq!(Catalog::owner(n).name, module.name);
            assert_eq!(Catalog::policy_key(n), key);
            let path = NamespacePath::parse(key).unwrap();
            assert_eq!(Catalog::resolve(&path).unwrap().path, key);
            assert_eq!(Catalog::resolve_path(suffix).unwrap().path, key);
            assert!(!n.value_type.is_empty() && !n.summary.is_empty(), "{key}");
            assert_eq!(n.schema.is_some(), n.describe.is_some(), "{key}");
            if matches!(n.shape, Shape::Inventory | Shape::Table) {
                assert!(n.schema.is_some(), "{key}");
            }
            use PolicyVerb::{Read, Run, Stream, Write};
            assert_eq!(n.verbs.contains(&Stream), n.watch.is_some(), "{key}");
            assert_eq!(
                n.verbs.contains(&Read),
                !matches!(n.shape, Shape::Stream | Shape::Action),
                "{key}"
            );
            assert_eq!(n.verbs.contains(&Run), n.shape == Shape::Action, "{key}");
            assert_eq!(n.verbs.contains(&Write), n.shape == Shape::Control, "{key}");
            for op in n.ops {
                assert!(n.verbs.contains(&op.verb), "{key}");
            }
            if let Some(parent) = n.provider.inherits_from {
                assert!(Catalog::lookup(parent).is_some(), "{key}");
            }
            for verb in [Read, Write, Run, Stream] {
                let ring = n.default_policy.for_verb(verb).expect("explicit policy");
                if !n.verbs.contains(&verb) && verb != Stream {
                    assert_eq!(ring, TrustRing::Off, "{key} {verb}");
                }
                if matches!(verb, Write | Run) || n.sensitivity == NamespaceSensitivity::Secret {
                    assert!(ring <= TrustRing::Local, "{key} {verb}");
                }
            }
        }
    }
}

#[test]
fn fixture_describes_and_dispatches_every_resource() {
    let engine =
        S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(FixtureFleetProvider));
    assert!(engine.wol_cache().list().is_empty());
    engine
        .wol_cache()
        .record_host_nics("node-zero", None, &engine.adapter().wol_nics().unwrap())
        .unwrap();
    engine.set_policy(CapabilityPolicy::default());
    let mut failures = Vec::new();
    for node in Catalog::nodes() {
        let key = node.path;
        let path = NamespacePath::parse(key).unwrap();
        let descriptor = engine.describe_namespace(&path).unwrap();
        assert_eq!(descriptor.namespace, key);
        assert!(!descriptor.backend.is_empty(), "{key}");
        assert!(
            descriptor.availability.implemented
                || descriptor.availability.unavailable_reason.is_some(),
            "{key}"
        );
        match engine.execute_str(&format!("describe {key}")).unwrap() {
            S2Response::DescribeDomain(d) => {
                assert_eq!(d.domain, key);
                assert_eq!(
                    (d.node_kind, d.sensitivity, d.access, &d.backend, &d.ops),
                    (
                        descriptor.kind,
                        descriptor.sensitivity,
                        descriptor.access,
                        &descriptor.backend,
                        &descriptor.ops
                    ),
                    "{key}"
                );
            }
            S2Response::DescribeNamespace(d) => assert_eq!(d.namespace, key),
            _ => panic!("no description for {key}"),
        }

        let target = key
            .replace("service/k.", "service[Spooler].")
            .replace("device/k.", "device[usb-ssd-1].");
        let command = match node.shape {
            Shape::Action => {
                let (root, verb) = target.rsplit_once('.').unwrap();
                let prefix = format!("{root} plan {verb}");
                if node.params.is_empty() && node.ops.is_empty() {
                    let invalid = format!("{prefix} unexpected");
                    assert!(
                        matches!(engine.execute_str(&invalid), Err(S2Error::Parse { .. })),
                        "parameterless action accepted an argument or reached a provider: {key}"
                    );
                }
                let args = match key {
                    "system.power.wake" => " node-zero",
                    "system.package.install" | "system.package.remove" => " ripgrep",
                    "system.package.suggestion.install" => " preview-jpeg",
                    _ => "",
                };
                // Execute live mode only against the fixture. Use a cache miss for
                // wake because UDP dispatch is owned by the engine itself.
                let live_args = if key == "system.power.wake" {
                    " no-such-cached-host"
                } else {
                    args
                };
                let live = format!("{root} do {verb}{live_args}");
                assert!(
                    engine
                        .for_caller(TrustRing::Local, true)
                        .execute_str(&live)
                        .is_err(),
                    "{live}"
                );
                assert!(
                    engine
                        .for_caller(TrustRing::Lan, false)
                        .execute_str(&live)
                        .is_err(),
                    "{live}"
                );
                match engine.execute_str(&live) {
                    Ok(S2Response::NamespaceReceipt(r)) => assert!(!r.dry_run),
                    Ok(S2Response::Mutation(r)) => assert!(!r.dry_run),
                    Err(S2Error::CapabilityUnavailable { reason, .. })
                        if key == "system.package.updates.install" =>
                    {
                        assert!(reason.contains("unsupported_backend"))
                    }
                    Err(S2Error::CapabilityUnavailable { .. })
                        if key.starts_with("system.power.policy.") => {}
                    Err(S2Error::NotFound { domain, .. }) if key == "system.power.wake" => {
                        assert_eq!(domain, "wol_cache")
                    }
                    other => failures.push(format!("{live}: {other:?}")),
                }
                format!("{prefix}{args}")
            }
            Shape::Stream if key.ends_with(".samples") => {
                let cmd = format!("watch {target} as wav");
                if !cfg!(feature = "media") {
                    assert!(parse_command_str(&cmd).is_err());
                    continue;
                }
                cmd
            }
            Shape::Stream => format!("watch {target}"),
            _ => target,
        };
        match engine.execute_str(&command) {
            Ok(S2Response::NamespaceRead(r)) => {
                assert_eq!(
                    (r.kind, r.sensitivity, r.access, r.backend),
                    (
                        descriptor.kind,
                        descriptor.sensitivity,
                        descriptor.access,
                        descriptor.backend
                    ),
                    "{key}"
                );
            }
            Ok(S2Response::WatchRequired(_)) => assert_eq!(node.shape, Shape::Stream),
            Ok(S2Response::NamespaceReceipt(r)) => assert!(r.dry_run),
            Ok(S2Response::Mutation(r)) => assert!(r.dry_run),
            Ok(_) if !matches!(node.shape, Shape::Stream | Shape::Action) => {}
            Err(S2Error::CapabilityUnavailable { .. })
                if matches!(
                    key,
                    "system.display.virtual"
                        | "system.power.policy"
                        | "system.power.policy.awake"
                        | "system.power.policy.restore"
                        | "system.package.updates.install"
                ) || (!cfg!(feature = "media")
                    && matches!(key, "system.display.capture" | "system.display.preview")) => {}
            other => failures.push(format!("{command}: {other:?}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn policy_is_canonical_and_private_even_with_broad_defaults() {
    use PolicyVerb::{Read, Run, Stream, Write};
    let policy = CapabilityPolicy::default();
    for key in policy.overrides.keys() {
        // A file is a media input, outside the query catalog.
        assert!(
            key == "system.file.read" || Catalog::lookup(key).is_some(),
            "{key}"
        );
    }
    assert_eq!(
        policy.effective_ceiling("system.clipboard", Stream, false),
        TrustRing::Off
    );
    let open = CapabilityPolicy::for_posture(PolicyPosture::OpenLanRead);
    for n in Catalog::nodes() {
        for &verb in n.verbs {
            if n.sensitivity == NamespaceSensitivity::Secret {
                assert!(
                    open.effective_ceiling(n.path, verb, false) <= TrustRing::Local,
                    "{}",
                    n.path
                );
            }
            if matches!(verb, Write | Run) {
                assert_eq!(open.effective_ceiling(n.path, verb, true), TrustRing::Off);
            }
            let mut blocked = open.clone();
            blocked
                .overrides
                .entry(n.path.into())
                .or_default()
                .set_verb(verb, Some(TrustRing::Off));
            assert_eq!(
                blocked.effective_ceiling(n.path, verb, false),
                TrustRing::Off,
                "{} {verb}",
                n.path
            );
        }
    }
    for path in [
        "recording.inventory",
        "console.screen",
        "display.capture",
        "display.preview",
        "clipboard.content",
    ] {
        assert!(
            !policy
                .effective_ceiling(path, Read, false)
                .allows(TrustRing::Mesh),
            "{path}"
        );
    }
}

#[test]
fn grammar_is_disjoint_and_retired_inputs_only_give_hints() {
    let mut reserved = Catalog::nodes()
        .map(|n| n.path[7..].split(['.', '/']).next().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(Catalog::SCOPES, ["this", "fleet"]);
    for &word in Catalog::VERBS.iter().chain(Catalog::SCOPES) {
        assert!(reserved.insert(word), "{word}");
    }
    let mut names = BTreeSet::new();
    for m in Catalog::MODULES.iter().flat_map(|c| c.monikers) {
        assert!(reserved.insert(m.alias), "{}", m.alias);
        assert!(names.insert(m.alias));
        assert_eq!(
            Catalog::resolve_path(m.alias).unwrap().path,
            m.canonical_prefix
        );
    }
    assert_eq!(
        names,
        BTreeSet::from([
            "hostname",
            "card",
            "doctor",
            "cpu",
            "gpu",
            "memory",
            "socket",
            "playback",
            "recording",
            "battery",
            "updates",
            "suggestions"
        ])
    );
    for (old, hint) in [
        ("services", "service.inventory"),
        ("processes", "process.inventory"),
        ("devices", "device.inventory"),
        ("sockets", "socket.inventory"),
        ("batteries", "battery.inventory"),
        ("thermals", "thermal.readings"),
        ("conditions", "condition.inventory"),
        ("packages", "package.inventory"),
        ("volume", "storage.volume"),
        ("lan/all card", "fleet/all"),
    ] {
        assert!(Catalog::resolve_path(old).is_none());
        let err = parse_command_str(old).unwrap_err();
        assert!(
            matches!(&err,S2Error::Parse{hint:h,..} if h.contains(hint)),
            "{old}: {err}"
        );
        parse_command_str(if old == "lan/all card" {
            "fleet/all card"
        } else {
            hint
        })
        .unwrap();
    }
}

#[test]
fn no_retired_sources_or_unrestricted_row_grants() {
    let crates = workspace().join("crates");
    for path in [
        "s2-engine/src/query_exec.rs",
        "s2-engine/src/namespace_exec.rs",
        "s2-engine/src/resources.rs",
        "s2-engine/src/resource_models.rs",
        "s2-spec/src/domains.rs",
        "s2-spec/src/namespace.rs",
        "s2-spec/src/manifest.rs",
        "s2-spec/src/schema.rs",
        "s2-node/src/render/domains.rs",
        "s2-node/src/render/namespaces.rs",
    ] {
        assert!(!crates.join(path).exists(), "{path}");
    }
    let banned = [
        concat!("Namespace", "Run"),
        concat!("parse_namespace", "_run"),
        concat!("OperationSelector::", "Subcommand"),
        concat!("PreviewByDefault", "Apply"),
        concat!("is_dry_run", "_flag"),
        concat!("commit_", "preview"),
        concat!("--", "as\""),
        concat!("--", "as="),
        concat!("--", "mime\""),
        concat!("--", "mime="),
        concat!("system.update.", "apply"),
        concat!("Canonical", "Domain"),
        concat!("TIER0_", "MONIKERS"),
        concat!("system.", "telemetry."),
        concat!("Permit::", "unrestricted"),
    ];
    let mut dirs = vec![crates.clone()];
    while let Some(dir) = dirs.pop() {
        for item in fs::read_dir(dir).unwrap() {
            let item = item.unwrap();
            let path = item.path();
            if item.file_type().unwrap().is_dir() {
                dirs.push(path);
                continue;
            }
            let relative = path.strip_prefix(&crates).unwrap();
            if relative.to_string_lossy().starts_with("s2-adapter-") {
                assert_ne!(item.file_name(), "namespaces.rs", "{relative:?}");
            }
            let bytes = fs::read(&path).unwrap();
            if let Ok(source) = std::str::from_utf8(&bytes) {
                for term in banned {
                    assert!(!source.contains(term), "{relative:?}: {term}");
                }
            }
        }
    }
}

#[test]
fn safe_crates_forbid_unsafe_at_the_root() {
    for name in [
        "spec",
        "engine",
        "media",
        "web",
        "fleet",
        "node",
        "adapter-linux",
        "adapter-freebsd",
    ] {
        let root = if name == "node" { "main" } else { "lib" };
        let path = workspace().join(format!("crates/s2-{name}/src/{root}.rs"));
        let source = fs::read_to_string(&path).unwrap();
        assert!(
            source
                .lines()
                .any(|line| line.trim() == "#![forbid(unsafe_code)]"),
            "{path:?}"
        );
    }
}

#[test]
fn release_dependency_boundaries() {
    for target in [
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-musl",
        "x86_64-unknown-freebsd",
    ] {
        for (package, minimal) in [
            ("s2-engine", false),
            ("s2-node", false),
            ("s2-engine", true),
        ] {
            let mut cargo = Command::new(env!("CARGO"));
            cargo.current_dir(workspace()).args([
                "tree",
                "--locked",
                "-p",
                package,
                "--target",
                target,
                "-e",
                "normal,build",
                "--prefix",
                "none",
                "--format",
                "{p}",
            ]);
            if minimal {
                cargo.arg("--no-default-features");
            }
            let result = cargo.output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            let stdout = String::from_utf8(result.stdout).unwrap();
            let names = stdout
                .lines()
                .filter_map(|line| line.split_whitespace().next())
                .collect::<BTreeSet<_>>();
            assert!(names.contains(package) && names.contains("s2-spec"));
            for dep in names {
                let forbidden = ["sqlite", "openssl", "aws-lc", "cmake"]
                    .iter()
                    .any(|s| dep.contains(s));
                assert!(
                    !(forbidden || minimal && matches!(dep, "s2-media" | "linqr-fs")),
                    "{target} {package} minimal={minimal}: {dep}"
                );
            }
        }
    }
}

#[test]
fn published_manifest_matches_the_catalog() {
    let doc = fs::read_to_string(workspace().join("docs/namespaces/MANIFEST.md")).unwrap();
    let mut context = "";
    let mut rows = Vec::new();
    for line in doc.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            context = heading;
        }
        if line.starts_with("| `system.") {
            rows.push((context.to_ascii_lowercase(), line.to_owned()));
        }
    }
    let expected: Vec<_> = Catalog::nodes()
        .map(|n| {
            let rule = &n.default_policy;
            let limits = [rule.read, rule.stream, rule.write, rule.run]
                .map(|r| r.unwrap().as_str())
                .join(" / ");
            let line = format!(
                "| `{}` | {:?} | `{}` | {} |",
                n.path, n.shape, n.value_type, limits
            );
            (Catalog::owner(n).name.to_owned(), line)
        })
        .collect();
    assert_eq!(rows.len(), expected.len());
    for (actual, node) in rows.iter().zip(expected) {
        assert_eq!(actual, &node);
    }
}

#[test]
fn media_inventory_is_private_typed_and_dormant_with_or_without_media() {
    let name = "system.media.pipeline.inventory";
    let node = Catalog::lookup(name).unwrap();
    assert_eq!(Catalog::owner(node).name, "desktop");
    assert_eq!(node.shape, Shape::Inventory);
    assert_eq!(node.default_policy.read, Some(TrustRing::Local));
    assert_eq!(node.default_policy.stream, Some(TrustRing::Local));
    let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
    engine.set_policy(CapabilityPolicy::default());
    let desc = engine
        .describe_namespace(&NamespacePath::parse(name).unwrap())
        .unwrap();
    assert_eq!(desc.availability.implemented, cfg!(feature = "media"));
    let query = "media.pipeline.inventory select id,sink_format,node_count,dropped_frames,duck_gain_db,subscriber_count";
    let S2Response::QueryResult { rows, .. } = engine.execute_str(query).unwrap() else {
        panic!("expected typed inventory")
    };
    assert!(rows.is_empty());
    assert!(matches!(
        engine.for_caller(TrustRing::Mesh, true).execute_str(query),
        Err(S2Error::PolicyDenied(_))
    ));
}

#[test]
fn catalog_controls_watch_and_commit() {
    use s2_spec::catalog::WatchKind;
    let engine =
        S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(FixtureFleetProvider));
    for n in Catalog::nodes() {
        let samples = n.watch.is_some_and(|w| {
            matches!(
                w.kind,
                WatchKind::PlaybackSamples | WatchKind::RecordingSamples
            )
        });
        let cmd = format!("watch {}{}", n.path, if samples { " as wav" } else { "" });
        let parsed = parse_command_str(&cmd);
        assert_eq!(
            matches!(parsed, Ok(s2_engine::S2Command::Watch(_))),
            n.watch.is_some() && (!samples || cfg!(feature = "media")),
            "{cmd}: {parsed:?}"
        );
        for b in Catalog::bindings().filter(|b| {
            b.subject == n.path && b.cardinality == s2_spec::catalog::TargetCardinality::Singleton
        }) {
            if b.subject != "system.power.policy" {
                continue;
            }
            let apply = format!("{} do {}", b.subject, b.verb);
            let preview = format!("{} plan {}", b.subject, b.verb);
            assert!(
                !parse_command_str(&preview)
                    .unwrap()
                    .plan()
                    .unwrap()
                    .mutates()
            );
            assert!(parse_command_str(&apply).unwrap().plan().unwrap().mutates());
            for (ring, ro) in [
                (TrustRing::Local, true),
                (TrustRing::Lan, false),
                (TrustRing::Mesh, false),
            ] {
                let e = engine.for_caller(ring, ro).execute_str(&apply).unwrap_err();
                assert!(
                    !matches!(e, S2Error::CapabilityUnavailable { .. }),
                    "reached provider: {e}"
                );
            }
        }
    }
}

#[test]
fn generic_consumers_do_not_dispatch_lists_of_resource_literals() {
    let root = workspace().join("crates");
    let mut files = vec![
        root.join("s2-engine/src/context/meta.rs"),
        root.join("s2-engine/src/adapter/inventory.rs"),
        root.join("s2-node/src/render/tables.rs"),
    ];
    for file in fs::read_dir(root.join("s2-engine/src/linq_parser")).unwrap() {
        let file = file.unwrap().path();
        if file.extension().is_some_and(|e| e == "rs") {
            files.push(file);
        }
    }
    for file in files {
        let src = fs::read_to_string(&file).unwrap();
        let body = src.split("#[cfg(test)]").next().unwrap();
        let mut arms = Vec::new();
        for line in body.lines() {
            let line = line.trim();
            if (line.starts_with("\"system.") || line.starts_with("| \"system."))
                && (line.contains("=>") || line.starts_with('|') || line.contains("\" | \"system."))
            {
                arms.push(line);
            }
        }
        // Existing context execution and typed relational joins own these dispatches.
        let allowed = match file.file_name().unwrap().to_str().unwrap() {
            "meta.rs" => &[
                "\"system.metric.inventory\"",
                "\"system.capability\" | \"system.capability.inventory\"",
                "\"system.condition.inventory\"",
                "\"system.diagnostics\"",
            ][..],
            "mod.rs" => &["\"system.service/k.dependencies\" | \"system.process.inventory\""][..],
            _ => &[],
        };
        for arm in arms {
            assert!(
                allowed.iter().any(|prefix| arm.starts_with(prefix)),
                "undeclared path switch in {}: {arm}",
                file.display()
            );
        }
    }
}

#[test]
fn direct_pipelines_return_ordered_dispositions_and_selections_keep_their_shape() {
    let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
    for (text, dispositions) in [
        ("package do refresh and upgrade", ["complete", "complete"]),
        (
            "update plan check and install scope=security",
            ["preview", "preview"],
        ),
        (
            "service/Spooler plan stop and start",
            ["preview", "preview"],
        ),
    ] {
        let response = engine.execute_str(text).unwrap();
        assert!(!response.action_failed(), "{response:?}");
        let S2Response::Batch { results, .. } = response else {
            panic!()
        };
        assert_eq!(results.len(), 2);
        for (step, disposition) in results.iter().zip(dispositions) {
            assert_eq!(
                serde_json::to_value(step).unwrap()["disposition"],
                disposition
            );
        }
    }
    for text in [
        "service.inventory where id=Spooler plan restart",
        "suggestions where installable=true plan install",
    ] {
        assert!(
            matches!(engine.execute_str(text), Ok(S2Response::SelectionActionReceipt(r)) if r.matched_count==1 && r.disposition==s2_spec::Disposition::Preview),
            "{text}"
        );
    }
}

#[test]
fn discovery_distinguishes_declaration_provider_and_caller() {
    let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
    let path = NamespacePath::parse("service[nginx.service]").unwrap();
    for (ring, clamped, permitted) in [
        (TrustRing::Local, false, true),
        (TrustRing::Local, true, false),
        (TrustRing::Lan, false, false),
    ] {
        let d = engine
            .describe_namespace_for_caller(&path, ring, clamped)
            .unwrap();
        let verb = d.actions.iter().find(|a| a.verb == "restart").unwrap();
        assert_eq!(verb.provider_supported, Some(true));
        assert_eq!(verb.caller_permitted, Some(permitted));
        assert_eq!(
            verb.action.as_deref(),
            Some(
                NamespacePath::parse("service[nginx.service].restart")
                    .unwrap()
                    .canonical
                    .as_str()
            )
        );
    }
    let S2Response::DescribeDomain(d) = engine.execute_str("describe updates").unwrap() else {
        panic!()
    };
    assert_eq!(d.verbs.len(), 1);
    assert_eq!(d.verbs[0].verb, "install");
    assert_eq!(d.verbs[0].provider_supported, Some(false));
    let mut policy = CapabilityPolicy::default();
    policy
        .overrides
        .entry("system.power.policy".into())
        .or_default()
        .set_verb(PolicyVerb::Read, Some(TrustRing::Off));
    engine.set_policy(policy);
    let d = engine
        .describe_namespace(&NamespacePath::parse("power.policy").unwrap())
        .unwrap();
    assert_eq!(d.actions.len(), 2);
    assert!(d.actions.iter().all(|a| a.caller_permitted == Some(false)));
}

#[test]
fn action_bindings_cover_every_action_and_resolve_real_schema_keys() {
    use s2_spec::catalog::TargetCardinality;
    for node in Catalog::nodes().filter(|n| n.shape == Shape::Action) {
        assert!(
            Catalog::bindings().any(|b| b.action == node.path),
            "{}",
            node.path
        );
    }
    for binding in Catalog::bindings() {
        let subject = Catalog::lookup(binding.subject).unwrap();
        let action = Catalog::lookup(binding.action).unwrap();
        assert_eq!(Catalog::owner(subject).name, Catalog::owner(action).name);
        assert_eq!(action.shape, Shape::Action);
        assert_eq!(action.verbs, [PolicyVerb::Run]);
        if binding.cardinality == TargetCardinality::Selection {
            let schema = subject.schema.unwrap()();
            assert!(!binding.identity_columns.is_empty());
            for key in binding.identity_columns {
                assert!(
                    schema.columns.iter().any(|col| col.path == [*key]),
                    "{} {key}",
                    binding.subject
                );
            }
        }
    }
}

#[test]
fn semantic_routers_and_discovery_use_the_catalog_and_broker_requires_read_effects() {
    let crates = workspace().join("crates");
    let broker = fs::read_to_string(crates.join("s2-fleet/src/member.rs")).unwrap();
    let read = broker
        .split("pub fn suggestion_read(")
        .nth(1)
        .unwrap()
        .split("#[test]")
        .next()
        .unwrap();
    assert!(read.contains("plan.mutates()") && read.contains("ActionMode::Plan"));
    assert!(!read.contains("ActionMode::Do"));
    let parser = fs::read_to_string(crates.join("s2-engine/src/linq_parser/actions.rs")).unwrap();
    let discovery = fs::read_to_string(crates.join("s2-spec/src/discovery.rs")).unwrap();
    assert!(parser.contains("Catalog::binding("));
    assert!(discovery.contains("Catalog::bindings()"));
    // None of the generic invokers should even need literal verb names.
    // This catches lists and lookup tables as well as match arms.
    for file in [
        "s2-engine/src/linq_parser/actions.rs",
        "s2-engine/src/admission.rs",
        "s2-spec/src/discovery.rs",
        "s2-engine/src/mcp.rs",
        "s2-node/src/main.rs",
        "s2-web/src/lib.rs",
    ] {
        let source = fs::read_to_string(crates.join(file)).unwrap();
        let production = source.split("#[cfg(test)]").next().unwrap();
        for binding in Catalog::bindings() {
            let verb = format!("\"{}\"", binding.verb);
            assert!(
                !production.contains(&verb),
                "hardcoded action {verb} in {file}"
            );
        }
    }
    for file in ["s2-web/ui/app.js", "s2-web/ui/index.html"] {
        let ui = fs::read_to_string(crates.join(file)).unwrap();
        for retired in [
            "--dry-run",
            "--apply",
            "set power.policy",
            "update.apply",
            "`run ",
            "\"run ",
            concat!("s2 ", "run "),
            "'run ",
            "fleet/all run ",
        ] {
            assert!(!ui.contains(retired), "{file}: {retired}");
        }
    }
}

#[test]
fn selected_updates_have_no_general_upgrade_dispatch() {
    let crates = workspace().join("crates");
    let coordinator =
        fs::read_to_string(crates.join("s2-engine/src/select_exec/updates.rs")).unwrap();
    for method in ["plan_selected_updates(", "install_selected_updates("] {
        assert!(coordinator.contains(method));
    }
    for method in ["package_action(", "system_update_run(", "execute_str("] {
        assert!(!coordinator.contains(method), "{method}");
    }
    for file in [
        "s2-adapter-linux/src/packages/apt_selected.py",
        "s2-adapter-windows/src/packages/wua_selected.ps1",
    ] {
        let script = fs::read_to_string(crates.join(file)).unwrap();
        for forbidden in [
            " upgrade ",
            "dist-upgrade",
            "winget",
            "UsoClient",
            "package_action",
        ] {
            assert!(!script.contains(forbidden), "{file} contains {forbidden}");
        }
    }
}

#[test]
fn semantic_clauses_have_no_flag_aliases() {
    let codec = include_str!("../src/codec.rs");
    let clauses = codec
        .split_once(".clause(")
        .unwrap()
        .1
        .split_once(".build()")
        .unwrap()
        .0;
    assert!(!clauses.contains("--"), "semantic clauses use bare names");
    for clause in [
        "details",
        "changes-only",
        "no-initial",
        "every",
        "within",
        "width",
        "mode",
        "compression",
        "bins",
        "channels",
        "layout",
        "gain",
        "hw",
        "bitrate",
        "audio",
        "video",
        "loop",
    ] {
        for suffix in ["", "=value"] {
            let text = format!("watch events --{clause}{suffix}");
            let Err(S2Error::Parse { hint, .. }) = parse_command_str(&text) else {
                panic!("{text}")
            };
            assert!(hint.contains("Use") && hint.contains(clause), "{hint}");
        }
    }
}
