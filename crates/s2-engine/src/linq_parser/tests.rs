use super::*;

#[test]
fn parse_duration_supports_hz_and_fps_cadences() {
    assert_eq!(parse_duration("15hz").unwrap(), Duration::from_micros(66_667));
    assert_eq!(parse_duration("30hz").unwrap(), Duration::from_micros(33_333));
    assert_eq!(parse_duration("60hz").unwrap(), Duration::from_micros(16_667));
    assert_eq!(parse_duration("60Hz").unwrap(), Duration::from_micros(16_667));
    assert_eq!(parse_duration("120hz").unwrap(), Duration::from_micros(8_333));
    assert_eq!(parse_duration("30fps").unwrap(), Duration::from_micros(33_333));
    assert_eq!(parse_duration("30FPS").unwrap(), Duration::from_micros(33_333));
    assert_eq!(parse_duration("0.5hz").unwrap(), Duration::from_secs(2));
    assert_eq!(parse_duration("240hz").unwrap(), Duration::from_micros(4_167));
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
    let cmd = parse_command_str("watch screen.capture width=320 every 60hz").unwrap();
    match cmd {
        S2Command::Watch(spec) => {
            assert_eq!(spec.interval, Duration::from_micros(16_667));
            let disp = spec.display.expect("display target");
            assert_eq!(disp.monitor_key, None);
            assert!(!disp.is_preview);
        }
        other => panic!("expected Watch command, got {other:?}"),
    }

    let keyed = parse_command_str("watch screen.capture/mon-2 width=320 every 60hz").unwrap();
    match keyed {
        S2Command::Watch(spec) => {
            assert_eq!(spec.interval, Duration::from_micros(16_667));
            let disp = spec.display.expect("display target");
            assert_eq!(disp.monitor_key.as_deref(), Some("mon-2"));
            assert!(!disp.is_preview);
            assert_eq!(disp.policy_namespace(), "system.display.capture/mon-2");
        }
        other => panic!("expected Watch command, got {other:?}"),
    }
}

#[test]
fn shell_sugar_preserves_literals_and_native_lists() {
    let query = |text| parse_domain_query_str(CanonicalDomain::Processes, text).unwrap().wire_query;
    for (shell, native) in [
        ("where name has isnot", "where name contains isnot"),
        ("where pid -ge 2 && pid -lt 10", "where id>=2 and id<10"),
        ("where pid in (2,3) orderby pid descending select pid,name",
         "where id in (2, 3) order_by id desc fields id,name"),
        (r#"where name="a b""#, r#"where name eq "a b""#),
    ] {
        assert_eq!(query(shell), query(native), "{shell}");
    }
}
