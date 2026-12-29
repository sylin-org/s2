use super::*;

#[test]
fn parse_duration_supports_hz_and_fps_cadences() {
    assert_eq!(
        parse_duration("15hz").unwrap(),
        Duration::from_micros(66_667)
    );
    assert_eq!(
        parse_duration("30hz").unwrap(),
        Duration::from_micros(33_333)
    );
    assert_eq!(
        parse_duration("60hz").unwrap(),
        Duration::from_micros(16_667)
    );
    assert_eq!(
        parse_duration("60Hz").unwrap(),
        Duration::from_micros(16_667)
    );
    assert_eq!(
        parse_duration("120hz").unwrap(),
        Duration::from_micros(8_333)
    );
    assert_eq!(
        parse_duration("30fps").unwrap(),
        Duration::from_micros(33_333)
    );
    assert_eq!(
        parse_duration("30FPS").unwrap(),
        Duration::from_micros(33_333)
    );
    assert_eq!(parse_duration("0.5hz").unwrap(), Duration::from_secs(2));
    assert_eq!(
        parse_duration("240hz").unwrap(),
        Duration::from_micros(4_167)
    );
}

#[test]
fn parse_duration_rejects_invalid_frequencies() {
    let zero = parse_duration("0hz").unwrap_err();
    assert!(matches!(zero, S2Error::Parse { .. }));

    let neg = parse_duration("-30hz").unwrap_err();
    assert!(matches!(neg, S2Error::Parse { .. }));

    let too_high = parse_duration("241hz").unwrap_err();
    assert!(matches!(too_high, S2Error::Parse { .. }));

    let zero_fps = parse_duration("0fps").unwrap_err();
    assert!(matches!(zero_fps, S2Error::Parse { .. }));

    let bad_unit = parse_duration("60").unwrap_err();
    match bad_unit {
        S2Error::Parse { hint, .. } => assert!(hint.contains("hz")),
        other => panic!("expected parse error, got {other:?}"),
    }
}

#[test]
fn parse_display_watch_with_hz_cadence() {
    let cmd = parse_command_str("watch display.capture width=320 every 60hz").unwrap();
    match cmd {
        S2Command::Watch(spec) => {
            assert_eq!(spec.interval, Duration::from_micros(16_667));
            let disp = spec.display.expect("display target");
            assert_eq!(disp.monitor_key, None);
            assert!(!disp.is_preview);
        }
        other => panic!("expected Watch command, got {other:?}"),
    }

    let keyed = parse_command_str("watch display/mon-2.capture width=320 every 60hz").unwrap();
    match keyed {
        S2Command::Watch(spec) => {
            assert_eq!(spec.interval, Duration::from_micros(16_667));
            let disp = spec.display.expect("display target");
            assert_eq!(disp.monitor_key.as_deref(), Some("mon-2"));
            assert!(!disp.is_preview);
            assert_eq!(disp.policy_namespace(), "system.display/mon-2.capture");
        }
        other => panic!("expected Watch command, got {other:?}"),
    }
}

#[test]
fn shell_sugar_preserves_literals_and_native_lists() {
    let query = |text| {
        parse_domain_query_str(ResourcePath::PROCESS_INVENTORY, text)
            .unwrap()
            .wire_query
    };
    for (shell, native) in [
        ("where name has isnot", "where name contains isnot"),
        ("where pid -ge 2 && pid -lt 10", "where id>=2 and id<10"),
        (
            "where pid in (2,3) orderby pid descending select pid,name",
            "where id in (2, 3) order_by id desc fields id,name",
        ),
        (r#"where name="a b""#, r#"where name eq "a b""#),
    ] {
        assert_eq!(query(shell), query(native), "{shell}");
    }
}

#[test]
fn retired_names_are_only_hints() {
    for old in [
        "services",
        "processes",
        "devices",
        "sockets",
        "batteries",
        "thermals",
        "conditions",
        "packages",
        "lan",
        "volume",
        "ps",
        "ram",
        "vram",
        "caps",
        "ns",
        "screen",
        "clip",
        "time",
        "net",
        "pkg",
        "tty",
        "wtf",
        "system",
        "sysinfo",
        "spec",
        "cards",
        "peers",
        "nodes",
        "anomalies",
        "health",
        "audit",
        "capabilities",
        "mem",
        "pools",
        "memory_pools",
        "disk",
        "disks",
        "volumes",
        "fs",
        "dev",
        "hardware",
        "hw",
        "pci",
        "usb",
        "gpus",
        "svc",
        "daemon",
        "daemons",
        "scm",
        "proc",
        "procs",
        "tasks",
        "ports",
        "port",
        "listeners",
        "metrics",
        "signals",
        "telemetry",
        "load",
        "displays",
        "screens",
        "sessions",
        "event",
        "audio.volume",
        "audio.spectrum",
        "display.monitors",
        "audio.devices",
        "clipboard.mime",
        "lan/all",
    ] {
        let hint = Catalog::suggest_removed(old).unwrap();
        for cmd in [
            old.to_string(),
            format!("get {old}"),
            format!("describe {old}"),
            format!("watch {old}"),
        ] {
            assert!(
                matches!(parse_command_str(&cmd),Err(S2Error::Parse{hint:h,..}) if h.contains(hint)),
                "{cmd}"
            );
        }
    }
}
#[test]
fn inventory_fields_suggest_a_complete_command() {
    for scope in ["", "this ", "fleet/all "] {
        let err = parse_command_str(&format!("{scope}service where status=down")).unwrap_err();
        assert!(
            matches!(err,S2Error::Parse{message,hint} if message.contains("system.service") && hint.contains("service.inventory where status=down"))
        );
    }
}
#[test]
fn canonical_paths_monikers_and_bound_selectors() {
    for node in Catalog::nodes() {
        parse_command_str(&format!("describe {}", node.path)).unwrap();
    }
    for m in Catalog::MODULES.iter().flat_map(|m| m.monikers) {
        assert_eq!(
            parse_command_str(m.alias).unwrap(),
            parse_command_str(m.canonical_prefix).unwrap()
        );
    }
    for target in [
        "playback/dac-0.volume",
        "battery/pack-0.charge",
        "condition[thermal.pressure].severity",
        "metric[cpu.total]",
        "service/nginx plan restart",
    ] {
        parse_command_str(target).unwrap();
    }
    for bad in [
        "service.inventory/nginx",
        "service nginx",
        "volume.inventory",
        "screen.capture",
        "get packages.updates",
        "fleet/all ps",
    ] {
        assert!(parse_command_str(bad).is_err(), "{bad}");
    }
}

#[test]
fn action_zones_separate_operands_predicates_steps_and_sinks() {
    for operand in ["do", "plan", "\"do\"", "'plan'"] {
        let read = format!("service.inventory where id eq {operand}");
        assert!(
            matches!(parse_command_str(&read), Ok(S2Command::Query(_))),
            "{read}"
        );
        let pipeline = format!("{read} or id eq other and id ne third do stop and start as json");
        let S2Command::SelectAction {
            mode: ActionMode::Do,
            wire_query,
            steps,
            output_format: Some(_),
            ..
        } = parse_command_str(&pipeline).unwrap()
        else {
            panic!("{pipeline}")
        };
        assert!(wire_query.filter.is_some());
        assert_eq!(
            steps.iter().map(|s| s.verb.as_str()).collect::<Vec<_>>(),
            ["stop", "start"]
        );
    }
    for predicate in [
        "id ieq plan",
        "id ilike do",
        "id eq eq",
        "id contains plan",
        "(id eq do or id eq plan)",
    ] {
        let text = format!("service.inventory where {predicate} do restart");
        assert!(
            matches!(parse_command_str(&text), Ok(S2Command::SelectAction { .. })),
            "{text}"
        );
    }
    for literal in ["and", "then", "also", "as", "plan", "do"] {
        let text = format!("package plan install \"{literal}\" and refresh");
        let S2Command::ActionInvoke { steps, .. } = parse_command_str(&text).unwrap() else {
            panic!()
        };
        assert_eq!(steps[0].args, [literal]);
        assert_eq!(steps.len(), 2);
    }
    let dotted = parse_command_str("service[nginx.service] do restart").unwrap();
    assert!(dotted.plan().unwrap().mutates());
    let err = parse_command_str("service/nginx.service do restart").unwrap_err();
    assert!(
        err.to_string()
            .contains("Keys containing dots require brackets: service[nginx.service] do restart"),
        "{err}"
    );
}

#[test]
fn malformed_action_clauses_never_downgrade_to_reads() {
    for text in [
        "run service/nginx.restart",
        "power do reboot --dry-run",
        "power.policy do awake --apply",
    ] {
        assert!(
            matches!(parse_command_str(text),Err(S2Error::Parse{hint,..}) if hint.contains("plan") && hint.contains("do")),
            "{text}"
        );
    }
    for text in [
        "service/nginx do",
        "service/nginx do stop and",
        "service/nginx do and stop",
        "service/nginx do stop and and start",
        "service/nginx do stop and bogus",
        "package plan refresh as json and upgrade",
        "package do refresh and do upgrade",
        "service.inventory do restart",
        "suggestions plan install",
        "service.inventory where id eq nginx do restart as mp4",
        "updates do install and install",
        "fleet/all global package do refresh",
        "fleet/all scope=global updates plan install",
        "fleet/all global service.inventory where id=nginx do restart",
        "watch service.inventory do restart",
        "service.inventory watch do restart",
    ] {
        assert!(parse_command_str(text).is_err(), "{text}");
    }
    for clause in [
        "select id",
        "orderby id",
        "take 1",
        "skip 1",
        "distinct",
        "groupby id",
        "aggregate count",
        "having id",
        "watch",
    ] {
        let text = format!("service.inventory where id=nginx {clause} do restart");
        assert!(parse_command_str(&text).is_err(), "{text}");
    }
}

#[test]
fn constructed_actions_cannot_bypass_binding_or_filter_requirements() {
    let mut cmd = parse_command_str("service.inventory where id=nginx do restart").unwrap();
    if let S2Command::SelectAction { wire_query, .. } = &mut cmd {
        wire_query.filter = None;
    }
    assert!(cmd.plan().is_err());
    let mut cmd = parse_command_str("service/nginx do restart").unwrap();
    if let S2Command::ActionInvoke { steps, .. } = &mut cmd {
        steps[0].action_path = NamespacePath::parse("system.service/other.restart").unwrap();
    }
    assert!(cmd.plan().is_err());
}

#[cfg(feature = "fleet")]
#[test]
fn fleet_preview_preserves_subject_predicates_and_quoted_arguments() {
    for text in [
        "service.inventory where id eq do do restart",
        "package do install 'and' and refresh",
        "set hostname lab-node",
    ] {
        let mut cmd = parse_command_str(&format!("fleet/all per_host {text}")).unwrap();
        assert!(cmd.plan().unwrap().mutates());
        cmd.preview().unwrap();
        assert!(!cmd.plan().unwrap().mutates());
        let mut expected = parse_command_str(text).unwrap();
        expected.preview().unwrap();
        let S2Command::FleetExec { inner_cmd, .. } = cmd else {
            panic!()
        };
        assert_eq!(
            parse_command_str(crate::parse_fleet_scope_prefix(&inner_cmd).1).unwrap(),
            expected
        );
    }
}

#[cfg(feature = "media")]
#[test]
fn media_pass_and_is_read_only() {
    let text = "watch display.capture + playback.samples duck by recording.active=true floor -12db and gate by session.locked=false as mp4";
    let cmd = parse_command_str(text).unwrap();
    let plan = cmd.plan().unwrap();
    assert!(plan.streams() && !plan.mutates());
    assert!(parse_command_str(&text.replace("and gate", "do gate")).is_err());
}

#[test]
fn query_format_and_clipboard_options_are_shell_native() {
    for text in [
        "get clipboard.content mime=image/png",
        "get clipboard.content image/png",
        "service.inventory as json",
        "watch events format=ndjson",
    ] {
        parse_command_str(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    }
    for (prefix, flag) in [
        ("watch events", "as=ndjson"),
        ("service.inventory", "as json"),
        ("describe service", "as proto"),
        ("get clipboard.content", "mime=image/png"),
        ("get clipboard.content", "mime image/png"),
    ] {
        let text = format!("{prefix} --{flag}");
        assert!(
            matches!(parse_command_str(&text),Err(S2Error::Parse { hint,.. }) if hint.contains("as <format>") && hint.contains("mime=<type>"))
        );
    }
}
