use super::exec::infer_mime_from_path;
use super::*;

async fn execute_and_emit<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    tokens: &[String],
    opts: CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    execute_and_emit_with_tty(engine, tokens, opts, stdout, stderr, false).await
}

use s2_engine::FixtureAdapter;
use serde_json::Value;

fn args(slice: &[&str]) -> Vec<String> {
    slice.iter().map(|s| (*s).to_owned()).collect()
}

fn fixture_engine() -> Arc<S2Engine> {
    Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)))
}

#[tokio::test]
async fn human_fleet_delivers_each_block_once_and_documents_stay_whole() {
    let engine = Arc::new(S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(s2_engine::FixtureFleetProvider),
    ));
    for json in [false, true] {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["fleet/all", "service.inventory", "count"]),
            CliOptions {
                json,
                ..Default::default()
            },
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
        let text = String::from_utf8(out).unwrap();
        if json {
            let answer: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(answer["results"].as_array().unwrap().len(), 3);
        } else {
            assert_eq!(text.matches("COUNT (").count(), 3, "{text}");
            assert_eq!(text.matches("FLEET RESULT").count(), 1);
            assert!(text.lines().last().unwrap().starts_with("FLEET RESULT"));
        }
    }
}

#[test]
fn parses_global_flags_anywhere_in_argv() {
    let (opts, action) = parse_cli_args(&args(&[
        "this",
        "--json",
        "system.service.inventory",
        "--compact",
        "take",
        "5",
    ]))
    .unwrap();
    assert_eq!(
        opts,
        CliOptions {
            json: true,
            compact: true,
            out_path: None,
            in_path: None,
            raw: false,
        }
    );
    assert_eq!(
        action,
        CliAction::Execute {
            tokens: args(&["this", "system.service.inventory", "take", "5"])
        }
    );
}

#[test]
fn parses_serve_defaults_bind_port_read_only_no_mdns_and_no_koi() {
    let (_, act_default) = parse_cli_args(&args(&["serve"])).unwrap();
    assert_eq!(
        act_default,
        CliAction::Serve {
            files: Default::default(),
            addr: "127.0.0.1:7722".parse().unwrap(),
            read_only: false,
            locked: false,
            posture: None,
            no_mdns: false,
            no_koi: false,
        }
    );

    let (_, act_port) = parse_cli_args(&args(&["serve", "--port", "8088"])).unwrap();
    assert_eq!(
        act_port,
        CliAction::Serve {
            files: Default::default(),
            addr: "127.0.0.1:8088".parse().unwrap(),
            read_only: false,
            locked: false,
            posture: None,
            no_mdns: false,
            no_koi: false,
        }
    );

    let (_, act_bind_override) = parse_cli_args(&args(&[
        "serve",
        "--bind",
        "0.0.0.0:7722",
        "--port=9001",
        "--read-only",
        "--no-mdns",
        "--no-koi",
    ]))
    .unwrap();
    assert_eq!(
        act_bind_override,
        CliAction::Serve {
            files: Default::default(),
            addr: "0.0.0.0:9001".parse().unwrap(),
            read_only: true,
            locked: false,
            posture: None,
            no_mdns: true,
            no_koi: true,
        }
    );

    let (_, act_ro_short) = parse_cli_args(&args(&["serve", "--ro", "-p", "7733"])).unwrap();
    assert_eq!(
        act_ro_short,
        CliAction::Serve {
            files: Default::default(),
            addr: "127.0.0.1:7733".parse().unwrap(),
            read_only: true,
            locked: false,
            posture: None,
            no_mdns: false,
            no_koi: false,
        }
    );

    let (_, act_locked) = parse_cli_args(&args(&["serve", "--locked"])).unwrap();
    assert_eq!(
        act_locked,
        CliAction::Serve {
            files: Default::default(),
            addr: "127.0.0.1:7722".parse().unwrap(),
            read_only: false,
            locked: true,
            posture: None,
            no_mdns: false,
            no_koi: false,
        }
    );

    let (_, act_posture) = parse_cli_args(&args(&["serve", "--posture", "mesh_ops"])).unwrap();
    assert_eq!(
        act_posture,
        CliAction::Serve {
            files: Default::default(),
            addr: "127.0.0.1:7722".parse().unwrap(),
            read_only: false,
            locked: false,
            posture: Some(PolicyPosture::TrustedMeshOps),
            no_mdns: false,
            no_koi: false,
        }
    );

    let (_, act_posture_eq) = parse_cli_args(&args(&["serve", "--posture=local_only"])).unwrap();
    assert_eq!(
        act_posture_eq,
        CliAction::Serve {
            files: Default::default(),
            addr: "127.0.0.1:7722".parse().unwrap(),
            read_only: false,
            locked: false,
            posture: Some(PolicyPosture::LocalOnly),
            no_mdns: false,
            no_koi: false,
        }
    );

    let (_, act_help) = parse_cli_args(&args(&["serve", "--help"])).unwrap();
    assert_eq!(act_help, CliAction::ServeHelp);

    assert!(parse_cli_args(&args(&["serve", "--port", "notanumber"])).is_err());
    assert!(parse_cli_args(&args(&["serve", "--posture"])).is_err());
    assert!(parse_cli_args(&args(&["serve", "--posture", "bogus_mode"])).is_err());
    assert!(parse_cli_args(&args(&["serve", "--bogus"])).is_err());
}

#[test]
fn parses_launch_subcommand_flags() {
    let (_, act_default) = parse_cli_args(&args(&["launch"])).unwrap();
    assert_eq!(
        act_default,
        CliAction::Launch {
            files: Default::default(),
            addr: "127.0.0.1:7722".parse().unwrap(),
            read_only: false,
            locked: false,
            posture: None,
            no_mdns: false,
            no_koi: false,
            foreground: false,
            no_open: false,
        }
    );

    let (_, act_custom) = parse_cli_args(&args(&[
        "launch",
        "--bind",
        "0.0.0.0:7722",
        "-p",
        "7799",
        "--ro",
        "--locked",
        "--posture=trusted_mesh_ops",
        "--no-mdns",
        "--no-koi",
        "-f",
        "--no-open",
    ]))
    .unwrap();
    assert_eq!(
        act_custom,
        CliAction::Launch {
            files: Default::default(),
            addr: "0.0.0.0:7799".parse().unwrap(),
            read_only: true,
            locked: true,
            posture: Some(PolicyPosture::TrustedMeshOps),
            no_mdns: true,
            no_koi: true,
            foreground: true,
            no_open: true,
        }
    );

    let (_, act_help) = parse_cli_args(&args(&["launch", "--help"])).unwrap();
    assert_eq!(act_help, CliAction::LaunchHelp);
    assert!(parse_cli_args(&args(&["launch", "--posture", "unknown"])).is_err());
    assert!(parse_cli_args(&args(&["launch", "--bogus"])).is_err());

    let override_pol = apply_posture(
        CapabilityPolicy::default(),
        Some(PolicyPosture::TrustedMeshOps),
    );
    assert_eq!(override_pol.posture, PolicyPosture::TrustedMeshOps);
    assert_eq!(override_pol.defaults.run, Some(s2_spec::TrustRing::Mesh));
    assert_eq!(override_pol.defaults.write, Some(s2_spec::TrustRing::Mesh));
}

#[test]
fn parses_mcp_subcommand() {
    let (_, act) = parse_cli_args(&args(&["mcp"])).unwrap();
    assert_eq!(
        act,
        CliAction::Mcp {
            read_only: false,
            posture: None,
        }
    );

    let (_, act_ro) =
        parse_cli_args(&args(&["mcp", "--read-only", "--posture=local_only"])).unwrap();
    assert_eq!(
        act_ro,
        CliAction::Mcp {
            read_only: true,
            posture: Some(PolicyPosture::LocalOnly),
        }
    );

    let (_, act_help) = parse_cli_args(&args(&["mcp", "--help"])).unwrap();
    assert_eq!(act_help, CliAction::McpHelp);

    assert!(parse_cli_args(&args(&["mcp", "--bogus"])).is_err());
}

#[tokio::test]
async fn execute_and_emit_handles_json_compact_human_and_errors() {
    let engine = fixture_engine();

    // Compact JSON output
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&[
            "this",
            "system.service.inventory",
            "where",
            "status=up",
            "count",
        ]),
        CliOptions {
            json: true,
            compact: true,
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 1);
    let parsed: Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(parsed["kind"], "scalar_count");
    assert_eq!(parsed["count"], 3);

    // Error emits JSON to stderr and exits non-zero
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["this", "unknown_xyz"]),
        CliOptions {
            json: true,
            compact: true,
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::FAILURE);
    assert!(out.is_empty());
    let err_json: Value =
        serde_json::from_str(std::str::from_utf8(&err).unwrap().trim()).expect("valid JSON error");
    assert_eq!(err_json["kind"], "parse");
}

#[tokio::test]
async fn execute_and_emit_streams_ndjson_for_watch_and_then_watch_batches() {
    let engine = fixture_engine();

    // Pure watch stream -> 1-line NDJSON per event
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&[
            "this",
            "watch",
            "system.service.inventory",
            "where",
            "status=up",
            "take",
            "2",
            "within",
            "2s",
            "every",
            "20ms",
        ]),
        CliOptions::default(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let stdout_str = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = stdout_str.lines().collect();
    assert_eq!(lines.len(), 2);
    for line in lines {
        let ev: Value = serde_json::from_str(line).expect("NDJSON line");
        assert_eq!(ev["domain"], "system.service.inventory");
        assert_eq!(ev["event"], "snapshot");
    }

    // Sequential `then` batch ending in WatchRequired prints earlier step then streams watch NDJSON!
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&[
            "this",
            "system.service.inventory",
            "where",
            "status=up",
            "count",
            "then",
            "watch",
            "system.service.inventory",
            "where",
            "status=up",
            "take",
            "1",
            "within",
            "2s",
            "every",
            "20ms",
        ]),
        CliOptions {
            json: true,
            compact: true,
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let stdout_str = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = stdout_str.lines().collect();
    assert_eq!(
        lines.len(),
        2,
        "expected step 1 receipt + 1 watch event: {stdout_str}"
    );
    let step1: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(step1["kind"], "scalar_count");
    let step2_ev: Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(step2_ev["domain"], "system.service.inventory");
    assert_eq!(step2_ev["event"], "snapshot");
}

#[test]
fn parses_blob_io_flags_anywhere_in_argv() {
    let (opts, action) = parse_cli_args(&args(&[
        "get",
        "clipboard.content",
        "--out",
        "clipboard.png",
        "image/png",
        "--raw",
    ]))
    .unwrap();
    assert_eq!(opts.out_path.as_deref(), Some("clipboard.png"));
    assert!(opts.raw);
    assert_eq!(opts.in_path, None);
    assert_eq!(
        action,
        CliAction::Execute {
            tokens: args(&["get", "clipboard.content", "image/png"])
        }
    );

    let (opts_eq, action_eq) = parse_cli_args(&args(&[
        "--in=shot.png",
        "set",
        "clipboard.content",
        "--out=out.bin",
        "--json",
    ]))
    .unwrap();
    assert_eq!(opts_eq.in_path.as_deref(), Some("shot.png"));
    assert_eq!(opts_eq.out_path.as_deref(), Some("out.bin"));
    assert!(opts_eq.json);
    assert_eq!(
        action_eq,
        CliAction::Execute {
            tokens: args(&["set", "clipboard.content"])
        }
    );

    assert!(parse_cli_args(&args(&["get", "clipboard.content", "--out"])).is_err());
    assert!(parse_cli_args(&args(&["get", "clipboard.content", "--out="])).is_err());
    assert!(parse_cli_args(&args(&["set", "clipboard.content", "--in"])).is_err());
    assert!(parse_cli_args(&args(&["set", "clipboard.content", "--in="])).is_err());
}

#[test]
fn infers_mime_from_file_extensions() {
    assert_eq!(infer_mime_from_path("a.jpg"), "image/jpeg");
    assert_eq!(infer_mime_from_path("PHOTO.JPEG"), "image/jpeg");
    assert_eq!(infer_mime_from_path("shot.png"), "image/png");
    assert_eq!(infer_mime_from_path("icon.bmp"), "image/bmp");
    assert_eq!(infer_mime_from_path("anim.gif"), "image/gif");
    assert_eq!(infer_mime_from_path("pic.webp"), "image/webp");
    assert_eq!(infer_mime_from_path("logo.svg"), "image/svg+xml");
    assert_eq!(infer_mime_from_path("page.html"), "text/html");
    assert_eq!(infer_mime_from_path("data.json"), "application/json");
    assert_eq!(infer_mime_from_path("notes.md"), "text/plain");
    assert_eq!(infer_mime_from_path("doc.pdf"), "application/pdf");
    assert_eq!(
        infer_mime_from_path("unknown.xyz"),
        "application/octet-stream"
    );
    assert_eq!(infer_mime_from_path("-"), "application/octet-stream");
}

#[tokio::test]
async fn execute_and_emit_handles_clipboard_out_raw_and_smart_set_blob() {
    let engine = fixture_engine();
    let tmp_dir = crate::test_support::unique_path("cli-blob-test");
    std::fs::create_dir(&tmp_dir).unwrap();

    // 1. `s2 get clipboard.content --out <temp_file>` writes default fixture bytes cleanly
    let out_txt = tmp_dir.join("clip_out.txt");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["get", "clipboard.content"]),
        CliOptions {
            out_path: Some(out_txt.to_string_lossy().into_owned()),
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let written = std::fs::read_to_string(&out_txt).unwrap();
    assert_eq!(written, "S2 Semantic Substrate clipboard fixture");
    let receipt_line = String::from_utf8(out).unwrap();
    assert!(receipt_line.contains("wrote 39 B (text/plain;charset=utf-8) -> "));

    // 2. `s2 get clipboard.content image/png --out <temp_png> --json` writes PNG bytes & JSON receipt
    let out_png = tmp_dir.join("clip_out.png");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["get", "clipboard.content", "image/png"]),
        CliOptions {
            json: true,
            out_path: Some(out_png.to_string_lossy().into_owned()),
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let png_bytes = std::fs::read(&out_png).unwrap();
    assert_eq!(
        png_bytes,
        vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
    );
    let receipt_json: Value =
        serde_json::from_str(std::str::from_utf8(&out).unwrap().trim()).unwrap();
    assert_eq!(receipt_json["kind"], "blob_written");
    assert_eq!(receipt_json["mime"], "image/png");
    assert_eq!(receipt_json["bytes"], 8);

    // 3. `s2 get clipboard.content image/png --raw` streams raw bytes without trailing newline
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["get", "clipboard.content", "image/png"]),
        CliOptions {
            raw: true,
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    assert_eq!(out, vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);

    // 4. `s2 plan set clipboard.content <temp_jpg>` infers image/jpeg and returns planned_dry_run
    let temp_jpg = tmp_dir.join("sample.jpg");
    std::fs::write(&temp_jpg, [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]).unwrap();
    let temp_jpg_str = temp_jpg.to_string_lossy().into_owned();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["plan", "set", "clipboard.content", &temp_jpg_str]),
        CliOptions {
            json: true,
            compact: true,
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let set_json: Value = serde_json::from_str(std::str::from_utf8(&out).unwrap().trim()).unwrap();
    assert_eq!(set_json["kind"], "namespace_receipt");
    assert_eq!(set_json["namespace"], "system.clipboard.content");
    assert_eq!(set_json["outcome"], "planned_dry_run");
    assert_eq!(set_json["current"]["mime"], "image/jpeg");
    assert_eq!(set_json["current"]["bytes"], 6);

    // 5. `s2 plan set clipboard.content <temp_jpg> text/uri-list` canonicalizes into file:/// URI
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&[
            "plan",
            "set",
            "clipboard.content",
            &temp_jpg_str,
            "text/uri-list",
        ]),
        CliOptions {
            json: true,
            compact: true,
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    let uri_json: Value = serde_json::from_str(std::str::from_utf8(&out).unwrap().trim()).unwrap();
    assert_eq!(uri_json["outcome"], "planned_dry_run");
    assert_eq!(uri_json["current"]["mime"], "text/uri-list");
    assert!(
        uri_json["current"]["preview"]
            .as_str()
            .unwrap_or("")
            .starts_with("file:///")
    );

    // 6. `s2 plan set clipboard.content --in <temp_jpg>` reads bytes & infers image/jpeg
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["plan", "set", "clipboard.content"]),
        CliOptions {
            json: true,
            compact: true,
            in_path: Some(temp_jpg_str.clone()),
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    let in_json: Value = serde_json::from_str(std::str::from_utf8(&out).unwrap().trim()).unwrap();
    assert_eq!(in_json["outcome"], "planned_dry_run");
    assert_eq!(in_json["current"]["mime"], "image/jpeg");
    assert_eq!(in_json["current"]["bytes"], 6);

    // 7. `s2 get audio.playback.inventory select id,name` renders clean table
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["get", "audio.playback.inventory", "select", "id,name"]),
        CliOptions::default(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let table = String::from_utf8(out).unwrap();
    assert!(table.contains("SYSTEM.AUDIO.PLAYBACK.INVENTORY"));
    assert!(table.contains("id"));
    assert!(table.contains("name"));
    assert!(table.contains("rows: "));
    assert!(!table.contains('\x1b'));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

// Minimal RFC 8949 CBOR structural decoder for verifying CLI binary wire output.
fn decode_cbor_test_item(bytes: &[u8], pos: &mut usize) -> Result<Value, String> {
    let head = *bytes.get(*pos).ok_or_else(|| "unexpected EOF".to_owned())?;
    *pos += 1;
    let major = head >> 5;
    let ai = head & 0x1F;

    let read_arg = |bytes: &[u8], pos: &mut usize, ai: u8| -> Result<u64, String> {
        match ai {
            0..=23 => Ok(u64::from(ai)),
            24 => {
                let b = *bytes.get(*pos).ok_or_else(|| "EOF u8".to_owned())?;
                *pos += 1;
                Ok(u64::from(b))
            }
            25 => {
                let s = bytes
                    .get(*pos..*pos + 2)
                    .ok_or_else(|| "EOF u16".to_owned())?;
                *pos += 2;
                Ok(u64::from(u16::from_be_bytes([s[0], s[1]])))
            }
            26 => {
                let s = bytes
                    .get(*pos..*pos + 4)
                    .ok_or_else(|| "EOF u32".to_owned())?;
                *pos += 4;
                Ok(u64::from(u32::from_be_bytes([s[0], s[1], s[2], s[3]])))
            }
            27 => {
                let s = bytes
                    .get(*pos..*pos + 8)
                    .ok_or_else(|| "EOF u64".to_owned())?;
                *pos += 8;
                Ok(u64::from_be_bytes([
                    s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
                ]))
            }
            other => Err(format!("unsupported CBOR additional info {other}")),
        }
    };

    match major {
        0 => Ok(json!(read_arg(bytes, pos, ai)?)),
        1 => {
            let n = read_arg(bytes, pos, ai)?;
            Ok(json!(-1_i128 - i128::from(n)))
        }
        2 => {
            let len = read_arg(bytes, pos, ai)? as usize;
            let s = bytes
                .get(*pos..*pos + len)
                .ok_or_else(|| "EOF bytes".to_owned())?;
            *pos += len;
            Ok(json!(s))
        }
        3 => {
            let len = read_arg(bytes, pos, ai)? as usize;
            let s = bytes
                .get(*pos..*pos + len)
                .ok_or_else(|| "EOF text".to_owned())?;
            *pos += len;
            let text = std::str::from_utf8(s).map_err(|e| e.to_string())?;
            Ok(Value::String(text.to_owned()))
        }
        4 => {
            let len = read_arg(bytes, pos, ai)? as usize;
            let mut arr = Vec::with_capacity(len);
            for _ in 0..len {
                arr.push(decode_cbor_test_item(bytes, pos)?);
            }
            Ok(Value::Array(arr))
        }
        5 => {
            let len = read_arg(bytes, pos, ai)? as usize;
            let mut map = serde_json::Map::with_capacity(len);
            for _ in 0..len {
                let k = decode_cbor_test_item(bytes, pos)?;
                let v = decode_cbor_test_item(bytes, pos)?;
                let key_str = k.as_str().unwrap_or("").to_owned();
                map.insert(key_str, v);
            }
            Ok(Value::Object(map))
        }
        7 => match ai {
            20 => Ok(Value::Bool(false)),
            21 => Ok(Value::Bool(true)),
            22 | 23 => Ok(Value::Null),
            26 => {
                let s = bytes
                    .get(*pos..*pos + 4)
                    .ok_or_else(|| "EOF f32".to_owned())?;
                *pos += 4;
                Ok(json!(f32::from_be_bytes([s[0], s[1], s[2], s[3]])))
            }
            27 => {
                let s = bytes
                    .get(*pos..*pos + 8)
                    .ok_or_else(|| "EOF f64".to_owned())?;
                *pos += 8;
                Ok(json!(f64::from_be_bytes([
                    s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]
                ])))
            }
            other => Err(format!("unsupported CBOR simple/float {other}")),
        },
        other => Err(format!("unsupported CBOR major type {other}")),
    }
}

fn decode_protobuf_varint_test(bytes: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut value = 0_u64;
    let mut shift = 0_u32;
    for step in 0..10 {
        let b = *bytes
            .get(*pos)
            .ok_or_else(|| "truncated varint".to_owned())?;
        *pos += 1;
        value |= u64::from(b & 0x7F) << shift;
        if (b & 0x80) == 0 {
            return Ok(value);
        }
        if step == 9 {
            return Err("varint overflow".to_owned());
        }
        shift += 7;
    }
    Err("varint overflow".to_owned())
}

fn count_protobuf_batch_rows(bytes: &[u8]) -> Result<usize, String> {
    let mut pos = 0usize;
    let mut rows = 0usize;
    while pos < bytes.len() {
        let tag = decode_protobuf_varint_test(bytes, &mut pos)?;
        if tag != 0x0A {
            return Err(format!(
                "expected repeated field 1 tag 0x0A, got 0x{tag:02X}"
            ));
        }
        let len = decode_protobuf_varint_test(bytes, &mut pos)? as usize;
        if pos + len > bytes.len() {
            return Err("truncated protobuf row message".to_owned());
        }
        if len == 0 {
            return Err("empty protobuf row message".to_owned());
        }
        pos += len;
        rows += 1;
    }
    Ok(rows)
}

fn count_protobuf_delimited_frames(bytes: &[u8]) -> Result<usize, String> {
    let mut pos = 0usize;
    let mut frames = 0usize;
    while pos < bytes.len() {
        let len = decode_protobuf_varint_test(bytes, &mut pos)? as usize;
        if pos + len > bytes.len() {
            return Err("truncated length-delimited protobuf frame".to_owned());
        }
        if len == 0 {
            return Err("empty length-delimited protobuf frame".to_owned());
        }
        pos += len;
        frames += 1;
    }
    Ok(frames)
}

#[tokio::test]
async fn execute_and_emit_cbor_protobuf_ndjson_json_and_proto_schema() {
    let engine = fixture_engine();
    let tmp_dir = crate::test_support::unique_path("cli-wire-test");
    std::fs::create_dir(&tmp_dir).unwrap();

    let expected_proc_rows = engine.adapter().processes().unwrap().len().min(2);
    assert!(expected_proc_rows >= 1);

    // 1. `s2 system.process.inventory take 2 as cbor --raw` decodes valid RFC 8949 CBOR array of process maps
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["system.process.inventory", "take", "2", "as", "cbor"]),
        CliOptions {
            raw: true,
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    assert!(!out.is_empty());
    let mut pos = 0usize;
    let decoded = decode_cbor_test_item(&out, &mut pos).expect("valid CBOR");
    assert_eq!(pos, out.len(), "expected exact CBOR consumption");
    let arr = decoded.as_array().expect("CBOR array");
    assert_eq!(arr.len(), expected_proc_rows);
    assert!(arr[0].get("id").is_some());
    assert!(arr[0].get("name").is_some());

    // 2. `s2 system.service.inventory take 2 as cbor-seq --raw` decodes 2 sequential CBOR maps
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["system.service.inventory", "take", "2", "as", "cbor-seq"]),
        CliOptions {
            raw: true,
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let mut pos = 0usize;
    let mut count = 0usize;
    while pos < out.len() {
        let item = decode_cbor_test_item(&out, &mut pos).expect("valid cbor-seq item");
        assert!(item.is_object());
        count += 1;
    }
    assert_eq!(count, 2);

    // 3. `s2 system.process.inventory take 2 as protobuf --raw` produces valid non-empty Protobuf v3 batch
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["system.process.inventory", "take", "2", "as", "protobuf"]),
        CliOptions {
            raw: true,
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    assert!(!out.is_empty());
    assert_eq!(
        count_protobuf_batch_rows(&out).expect("valid protobuf batch"),
        expected_proc_rows
    );

    // 4. `s2 system.process.inventory take 2 as protobuf --out <file>` writes raw bytes & prints crisp receipt
    let out_pb = tmp_dir.join("procs.pb");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["system.process.inventory", "take", "2", "as", "protobuf"]),
        CliOptions {
            out_path: Some(out_pb.to_string_lossy().into_owned()),
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let pb_bytes = std::fs::read(&out_pb).unwrap();
    assert_eq!(
        count_protobuf_batch_rows(&pb_bytes).unwrap(),
        expected_proc_rows
    );
    let receipt = String::from_utf8(out).unwrap();
    assert!(
        receipt.contains(&format!(
            "wrote {} B (application/x-protobuf) -> ",
            pb_bytes.len()
        )),
        "unexpected receipt: {receipt}"
    );

    // 5. Interactive TTY guard suppresses raw binary garbage and shows MIME, bytes, and `next:`
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit_with_tty(
        &engine,
        &args(&["system.process.inventory", "take", "2", "as", "protobuf"]),
        CliOptions::default(),
        &mut out,
        &mut err,
        true,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let tty_summary = String::from_utf8(out).expect("valid UTF-8 summary on TTY");
    assert!(tty_summary.contains("application/x-protobuf"));
    assert!(tty_summary.contains(&format!("{} B", pb_bytes.len())));
    assert!(tty_summary.contains("next:"));
    assert!(tty_summary.contains("--out"));
    assert!(tty_summary.contains("--raw"));

    // 6. `s2 system.service.inventory take 2 as ndjson` emits 2 clean JSON lines
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["system.service.inventory", "take", "2", "as", "ndjson"]),
        CliOptions::default(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let ndjson = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = ndjson.lines().collect();
    assert_eq!(lines.len(), 2);
    for line in lines {
        let row: Value = serde_json::from_str(line).expect("valid NDJSON row");
        assert!(row.get("id").is_some());
    }

    // 7. `s2 system.process.inventory as proto` and `s2 describe system.process.inventory as proto` emit proto3 schema
    for cmd_tokens in [
        args(&["system.process.inventory", "as", "proto"]),
        args(&["describe", "system.process.inventory", "as", "proto"]),
    ] {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &cmd_tokens,
            CliOptions::default(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(err.is_empty());
        let proto = String::from_utf8(out).unwrap();
        assert!(proto.contains("syntax = \"proto3\";"), "proto:\n{proto}");
        assert!(
            proto.contains("message ProcessRecordBatch"),
            "proto:\n{proto}"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn execute_and_emit_display_compression_jpeg_and_encoder_receipt() {
    let engine = fixture_engine();
    let tmp_dir = crate::test_support::unique_path("cli-display-test");
    std::fs::create_dir(&tmp_dir).unwrap();

    // 1. `s2 get display.preview compression=lossy --out <path>` writes encoded bytes cleanly
    let out_lossy = tmp_dir.join("preview_lossy.jpg");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["get", "display.preview", "compression=lossy"]),
        CliOptions {
            out_path: Some(out_lossy.to_string_lossy().into_owned()),
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let written = std::fs::read(&out_lossy).unwrap();
    assert!(!written.is_empty());
    let receipt = String::from_utf8(out).unwrap();
    assert!(receipt.contains("wrote "), "receipt: {receipt}");

    // 2. `s2 get display.preview as image/jpeg --out <path>` writes encoded bytes cleanly
    let out_jpeg = tmp_dir.join("preview_as_jpeg.jpg");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["get", "display.preview", "as", "image/jpeg"]),
        CliOptions {
            out_path: Some(out_jpeg.to_string_lossy().into_owned()),
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    assert!(!std::fs::read(&out_jpeg).unwrap().is_empty());

    // 3. Human-readable receipt without `--out` displays encoder cleanly (`display/mon-2.capture`)
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["get", "display/mon-2.capture", "width=160"]),
        CliOptions::default(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let human = String::from_utf8(out).unwrap();
    assert!(
        human.contains("encoder : rust/deflate-png"),
        "human:\n{human}"
    );
    assert!(human.contains("--out capture-mon-2.png"), "human:\n{human}");

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn execute_and_emit_streams_multipart_cbor_seq_and_protobuf_watches() {
    let engine = fixture_engine();

    // 1. `s2 watch display.capture width=160 compression=auto take 2 every 10ms as multipart/x-mixed-replace`
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&[
            "watch",
            "display.capture",
            "width=160",
            "compression=auto",
            "take",
            "2",
            "every",
            "10ms",
            "as",
            "multipart/x-mixed-replace",
        ]),
        CliOptions::default(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let lossy = String::from_utf8_lossy(&out);
    assert_eq!(
        lossy.matches("--s2-frame\r\n").count(),
        2,
        "expected 2 multipart boundaries"
    );
    assert!(lossy.contains("Content-Type: image/png\r\n"));
    assert!(lossy.contains("Content-Length: "));
    assert!(lossy.contains("X-S2-Encoder: rust/deflate-png\r\n"));
    assert!(lossy.contains("X-S2-Motion: "));
    assert!(lossy.contains("X-S2-Dominant-Color: #"));
    // Verify real PNG magic signature is present inside raw frame bytes (zero Base64!)
    let png_magic = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    assert!(
        out.windows(png_magic.len()).any(|w| w == png_magic),
        "expected raw PNG bytes in multipart frames"
    );

    // 2. `s2 watch system.service.inventory take 2 every 10ms as cbor-seq` streams valid RFC 8742 CBOR items
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&[
            "watch",
            "system.service.inventory",
            "take",
            "2",
            "every",
            "10ms",
            "as",
            "cbor-seq",
        ]),
        CliOptions::default(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    let mut pos = 0usize;
    let mut cbor_frames = 0usize;
    while pos < out.len() {
        let item = decode_cbor_test_item(&out, &mut pos).expect("valid cbor-seq watch frame");
        assert_eq!(item["domain"], "system.service.inventory");
        cbor_frames += 1;
    }
    assert_eq!(cbor_frames, 2);

    // 3. `s2 watch system.service.inventory take 2 every 10ms as protobuf` streams length-delimited Protobuf frames
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&[
            "watch",
            "system.service.inventory",
            "take",
            "2",
            "every",
            "10ms",
            "as",
            "protobuf",
        ]),
        CliOptions::default(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    assert_eq!(
        count_protobuf_delimited_frames(&out).expect("valid length-delimited protobuf stream"),
        2
    );
}

#[tokio::test]
async fn cli_watch_audio_as_wav_writes_valid_patched_wav_file() {
    let engine = fixture_engine();
    let tmp_dir = crate::test_support::unique_path("cli-wav-test");
    std::fs::create_dir(&tmp_dir).unwrap();
    let out_wav = tmp_dir.join("clip.wav");
    let out_wav_str = out_wav.to_string_lossy().into_owned();

    let (opts, action) = parse_cli_args(&args(&[
        "watch",
        "playback.samples",
        "take",
        "2",
        "within",
        "1s",
        "as",
        "wav",
        "--out",
        &out_wav_str,
    ]))
    .unwrap();
    let CliAction::Execute { tokens } = action else {
        panic!("expected Execute action");
    };

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(&engine, &tokens, opts, &mut out, &mut err).await;
    assert_eq!(
        code,
        ExitCode::SUCCESS,
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    assert!(
        err.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&err)
    );

    let bytes = std::fs::read(&out_wav).expect("temp WAV file exists");
    assert!(
        bytes.len() > 44,
        "expected WAV header + PCM payload, got {} B",
        bytes.len()
    );
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    assert_eq!(&bytes[12..16], b"fmt ");
    assert_eq!(&bytes[36..40], b"data");

    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let data_size = u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]);
    assert_eq!(riff_size, (bytes.len() - 8) as u32);
    assert_eq!(data_size, (bytes.len() - 44) as u32);

    let receipt = String::from_utf8(out).expect("UTF-8 receipt");
    assert!(
        receipt.contains(&format!(
            "wrote {} B (2 chunks, audio/wav, rust/wav) -> {out_wav_str}",
            bytes.len()
        )),
        "unexpected receipt: {receipt}"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn cli_watch_media_pipeline_blocks_raw_binary_on_tty() {
    let engine = fixture_engine();

    // Plain-text interactive TTY refusal for audio/wav
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit_with_tty(
        &engine,
        &args(&["watch", "playback.samples", "as", "wav"]),
        CliOptions::default(),
        &mut out,
        &mut err,
        true,
    )
    .await;
    assert_eq!(code, ExitCode::FAILURE);
    assert!(
        out.is_empty(),
        "must not emit raw binary bytes to interactive TTY stdout"
    );
    let err_str = String::from_utf8(err).expect("UTF-8 error guidance");
    assert!(
        err_str.contains(
            "binary media stream (audio/wav) requires --out <file> or --raw (or pipe stdout)"
        ),
        "unexpected TTY error:\n{err_str}"
    );
    assert!(
        err_str.contains("s2 watch playback.samples as wav --out clip.wav"),
        "expected ready-to-run example:\n{err_str}"
    );

    // Structured JSON interactive TTY refusal for video/mp4
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit_with_tty(
        &engine,
        &args(&["watch", "display.capture", "as", "mp4"]),
        CliOptions {
            json: true,
            compact: true,
            ..CliOptions::default()
        },
        &mut out,
        &mut err,
        true,
    )
    .await;
    assert_eq!(code, ExitCode::FAILURE);
    assert!(
        out.is_empty(),
        "must not emit raw MP4 bytes to interactive TTY stdout"
    );
    let err_json: Value =
        serde_json::from_str(std::str::from_utf8(&err).unwrap().trim()).expect("valid JSON");
    assert_eq!(err_json["kind"], "cli");
    assert!(err_json["error"].as_str().unwrap_or("").contains(
        "binary media stream (video/mp4) requires --out <file> or --raw (or pipe stdout)"
    ));
}

#[tokio::test]
async fn cli_watch_reactive_ppm_file_as_multipart() {
    let engine = fixture_engine();
    let tmp_dir = crate::test_support::unique_path("cli-ppm-test");
    std::fs::create_dir(&tmp_dir).unwrap();
    let ppm_path = tmp_dir.join("frame.ppm");

    // Write a tiny valid 4x4 P6 RGB PPM image
    let mut ppm_bytes = b"P6\n4 4\n255\n".to_vec();
    for y in 0..4u8 {
        for x in 0..4u8 {
            ppm_bytes.push(x.saturating_mul(60));
            ppm_bytes.push(y.saturating_mul(60));
            ppm_bytes.push(180);
        }
    }
    std::fs::write(&ppm_path, &ppm_bytes).expect("write temp .ppm");
    let ppm_str = ppm_path.to_string_lossy().into_owned();

    let (opts, action) = parse_cli_args(&args(&[
        "watch",
        &ppm_str,
        "take",
        "1",
        "as",
        "multipart/x-mixed-replace",
        "--raw",
    ]))
    .unwrap();
    let CliAction::Execute { tokens } = action else {
        panic!("expected Execute action");
    };

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(&engine, &tokens, opts, &mut out, &mut err).await;
    assert_eq!(
        code,
        ExitCode::SUCCESS,
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    assert!(
        err.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&err)
    );

    let lossy = String::from_utf8_lossy(&out);
    assert_eq!(
        lossy.matches("--s2-frame\r\n").count(),
        1,
        "expected 1 multipart boundary"
    );
    assert!(
        lossy.contains("Content-Type: image/png\r\n"),
        "expected image/png part header:\n{lossy}"
    );
    let png_magic = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    assert!(
        out.windows(png_magic.len()).any(|w| w == png_magic),
        "expected raw PNG bytes inside multipart frame"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn cli_console_render_png_and_watch_stream() {
    let engine = fixture_engine();

    // 1. Human-readable `s2 console` bordered header + screen lines
    let (opts, action) = parse_cli_args(&args(&["console.screen"])).unwrap();
    let CliAction::Execute { tokens } = action else {
        panic!("expected Execute action");
    };
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(&engine, &tokens, opts, &mut out, &mut err).await;
    assert_eq!(
        code,
        ExitCode::SUCCESS,
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    let rendered = String::from_utf8(out).unwrap();
    assert!(
        rendered.contains("CONSOLE: tty1 (80x25, cursor=17,4, unicode, color)"),
        "expected bordered console header, got:\n{rendered}"
    );
    assert!(rendered.contains("node-zero login:"));

    // 2. `s2 console as image/png --raw` emits valid PNG bytes
    let (opts, action) =
        parse_cli_args(&args(&["console.screen", "as", "image/png", "--raw"])).unwrap();
    let CliAction::Execute { tokens } = action else {
        panic!("expected Execute action");
    };
    let mut png_out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(&engine, &tokens, opts, &mut png_out, &mut err).await;
    assert_eq!(
        code,
        ExitCode::SUCCESS,
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    assert!(
        png_out.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        "expected valid PNG magic header"
    );

    // 3. `s2 watch console --json every 100ms within 250ms` emits NDJSON ConsoleDiffEvent
    let (opts, action) = parse_cli_args(&args(&[
        "--json",
        "watch",
        "console.screen",
        "every",
        "100ms",
        "within",
        "250ms",
    ]))
    .unwrap();
    let CliAction::Execute { tokens } = action else {
        panic!("expected Execute action");
    };
    let mut watch_out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(&engine, &tokens, opts, &mut watch_out, &mut err).await;
    assert_eq!(
        code,
        ExitCode::SUCCESS,
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    let text = String::from_utf8(watch_out).unwrap();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(
        lines.len(),
        1,
        "expected 1 initial full diff line, got:\n{text}"
    );
    let ev: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(ev["id"], "tty1");
    assert_eq!(ev["full"], true);
    assert_eq!(ev["seq"], 1);
}

#[tokio::test]
async fn cli_slice2_fleet_packages_and_update_commands_format_cleanly() {
    use s2_engine::FixtureFleetProvider;

    let engine = Arc::new(S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(FixtureFleetProvider),
    ));

    // 1. `s2 peer.inventory` -> lists discovered fleet cards cleanly
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["peer.inventory"]),
        CliOptions::default(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(
        code,
        ExitCode::SUCCESS,
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    let fleet_txt = String::from_utf8(out).unwrap();
    assert!(
        !fleet_txt.trim().is_empty(),
        "expected non-empty `s2 peer.inventory` output"
    );

    // The peer fixture supplies neither package inventories nor update workers.
    // Keep the detailed report even when every destination fails.
    for command in [
        args(&["fleet/all", "package.updates"]),
        args(&["fleet/all", "update", "plan", "install"]),
    ] {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code =
            execute_and_emit(&engine, &command, CliOptions::default(), &mut out, &mut err).await;
        let report = String::from_utf8(out).unwrap();
        assert_eq!(code, ExitCode::FAILURE, "{report}");
        assert!(report.contains("FLEET RESULT:"), "{report}");
        assert!(
            report.contains(&format!(
                "FAILURES ({}):",
                FixtureFleetProvider::sample_cards().len()
            )),
            "{report}"
        );
    }

    // 3b. Local `s2 update plan install` -> formats [PLAN] receipt cleanly
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["update", "plan", "install"]),
        CliOptions::default(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(
        code,
        ExitCode::SUCCESS,
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    let local_upd = String::from_utf8(out).unwrap();
    assert!(
        local_upd.contains("system.update.install") && local_upd.contains("[PLAN]"),
        "expected system.update.install [PLAN] receipt, got:\n{local_upd}"
    );

    // 4. `s2 package.inventory` -> lists packages cleanly
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["system.package.inventory"]),
        CliOptions::default(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(
        code,
        ExitCode::SUCCESS,
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    let pkgs_txt = String::from_utf8(out).unwrap();
    assert!(
        pkgs_txt.contains("system.package.inventory") || pkgs_txt.contains("NAME"),
        "expected package table output, got:\n{pkgs_txt}"
    );

    // 5. `s2 get update` -> formats system.update status cleanly
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["get", "update"]),
        CliOptions::default(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(
        code,
        ExitCode::SUCCESS,
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    let upd_txt = String::from_utf8(out).unwrap();
    assert!(
        upd_txt.contains("system.update"),
        "expected system.update report, got:\n{upd_txt}"
    );

    // 6. `s2 watch update take 1` -> streams valid NDJSON event for system.update
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_and_emit(
        &engine,
        &args(&["watch", "update", "take", "1"]),
        CliOptions::default(),
        &mut out,
        &mut err,
    )
    .await;
    assert_eq!(
        code,
        ExitCode::SUCCESS,
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    assert!(
        err.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&err)
    );
    let watch_txt = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = watch_txt.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(
        lines.len(),
        1,
        "expected 1 snapshot line, got:\n{watch_txt}"
    );
    let ev: Value = serde_json::from_str(lines[0]).expect("valid NDJSON event");
    assert_eq!(ev["domain"], "system.update");
    assert_eq!(ev["event"], "snapshot");
}

#[tokio::test]
async fn bare_pulse_and_intent_help() {
    let engine = fixture_engine();
    for argv in [&[][..], &["-h"], &["--help"], &["help"]] {
        let (opts, CliAction::Execute { tokens }) = parse_cli_args(&args(argv)).unwrap() else {
            panic!()
        };
        let mut out = vec![];
        assert_eq!(
            execute_and_emit(&engine, &tokens, opts, &mut out, &mut vec![]).await,
            ExitCode::SUCCESS
        );
        let text = String::from_utf8(out).unwrap();
        if argv.is_empty() {
            assert!(matches!(parse_tokens(&tokens), Ok(S2Command::HostRollup)));
            assert!(!text.is_empty() && !text.contains("Check Your Fleet"));
        } else {
            for group in [
                "Check This Machine",
                "Check Your Fleet",
                "Watch, Diff & History",
                "Operate & Serve",
            ] {
                assert!(text.contains(group));
            }
            for jargon in [
                "zero hardware I/O",
                "1-turn",
                "archetypes",
                "having <subcol>",
            ] {
                assert!(!text.contains(jargon));
            }
        }
    }
}

#[test]
fn local_and_fleet_collection_nouns_share_the_typed_query() {
    for (noun, path, field) in [
        (
            "system.power.battery.inventory",
            "system.power.battery.inventory",
            "id",
        ),
        (
            "system.thermal.readings",
            "system.thermal.readings",
            "sensor",
        ),
        (
            "system.condition.inventory",
            "system.condition.inventory",
            "id",
        ),
        ("system.package.inventory", "system.package.inventory", "id"),
        ("system.package.updates", "system.package.updates", "id"),
        (
            "system.package.suggestion.inventory",
            "system.package.suggestion.inventory",
            "id",
        ),
        ("system.diagnostics", "system.diagnostics", "category"),
    ] {
        for tail in [
            "".into(),
            "count".into(),
            format!("where {field} ne test orderby {field} take 2 select {field}"),
        ] {
            let input = format!("{noun} {tail} --json");
            let (opts, CliAction::Execute { tokens }) = parse_cli_args(
                &input
                    .split_whitespace()
                    .map(String::from)
                    .collect::<Vec<_>>(),
            )
            .unwrap() else {
                panic!()
            };
            assert!(opts.json);
            match parse_tokens(&tokens).unwrap() {
                S2Command::NamespaceGet {
                    path: actual,
                    query,
                    ..
                } => {
                    assert_eq!(actual.canonical, path);
                    assert_eq!(query.is_some(), !tail.is_empty());
                }
                S2Command::Query(q) => {
                    assert_eq!(q.domain.name(), path);
                    assert_eq!(q.wire_query == Default::default(), tail.is_empty());
                }
                other => panic!("{input}: {other:?}"),
            }
            let mut remote = args(&["fleet/all"]);
            remote.extend(tokens);
            let S2Command::FleetExec {
                target_host,
                inner_cmd,
                ..
            } = parse_tokens(&remote).unwrap()
            else {
                panic!()
            };
            assert_eq!(target_host, "all");
            assert_eq!(inner_cmd, format!("{path} {tail}").trim());
        }
    }
}

#[test]
fn unattended_options_are_explicit_and_local() {
    for (argv, ok) in [
        (&["install", "--read-only", "--user"][..], true),
        (&["uninstall", "--machine", "--apply"], true),
        (&["install", "--machine", "--user"], false),
        (
            &["logs", "--follow", "--tail", "0", "--log-dir", "logs"],
            true,
        ),
        (&["logs", "--tail", "-1"], false),
        (
            &[
                "history",
                "--since",
                "24h",
                "--db",
                "archive.db",
                "--domain",
                "memory.inventory",
                "--json",
            ],
            true,
        ),
        (&["history", "--since", "0h"], false),
        (&["serve", "--no-log-file", "--log-dir", "logs"], false),
    ] {
        assert_eq!(parse_cli_args(&args(argv)).is_ok(), ok, "{argv:?}");
    }
    let (_, CliAction::Serve { files, .. }) =
        parse_cli_args(&args(&["serve", "--history", "local.db", "--no-log-file"])).unwrap()
    else {
        panic!()
    };
    assert!(files.disabled);
    assert_eq!(files.history.as_deref(), Some(Path::new("local.db")));
}

#[cfg(not(feature = "history"))]
#[test]
fn default_history_explains_build_switch() {
    assert!(
        journal::show(Default::default(), false)
            .unwrap_err()
            .to_string()
            .contains("--features history")
    );
}

#[tokio::test]
async fn media_pass_cli_accepts_negative_operands_and_frames_gated_video() {
    let engine = fixture_engine();
    for (cmd, prefix) in [
        (
            "watch playback.samples duck by recording.samples where rms_db gt -28 sustained 80ms floor -14db attack 5ms release 200ms take 2 as wav --raw",
            b"RIFF".as_slice(),
        ),
        (
            "watch playback.samples + recording.samples mix take 2 as wav --raw",
            b"RIFF",
        ),
        (
            "watch display.capture width=160 gate by session.locked=false take 1 within 2s as mjpeg --raw",
            b"--s2-frame\r\n",
        ),
    ] {
        let tokens = cmd.split_whitespace().collect::<Vec<_>>();
        let (opts, action) = parse_cli_args(&args(&tokens)).unwrap();
        let CliAction::Execute { tokens } = action else {
            panic!()
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = execute_and_emit(&engine, &tokens, opts, &mut out, &mut err).await;
        assert_eq!(
            code,
            ExitCode::SUCCESS,
            "{cmd}: {}",
            String::from_utf8_lossy(&err)
        );
        assert!(out.starts_with(prefix) && out.len() > 44);
    }
}

// Parse documentation without executing actions, opening devices or writing output.
#[test]
fn public_guide_commands_parse_including_media_recipes() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut checked = 0;
    for file in [
        "README.md",
        "VISION.md",
        "CONTINUATION.md",
        "CONTRIBUTING.md",
        "SECURITY.md",
        "docs/QUICKSTART.md",
        "docs/HOWTO.md",
        "docs/CODEC.md",
        "docs/namespaces/MANIFEST.md",
        "docs/namespaces/README.md",
        "docs/namespaces/STANDARD.md",
        "docs/namespaces/USAGE.md",
        "docs/adapters/ADAPTER_PLAYBOOK.md",
        "docs/adapters/freebsd.md",
        "docs/adapters/linux.md",
        "docs/adapters/README.md",
        "docs/adapters/windows.md",
    ] {
        let guide = std::fs::read_to_string(root.join(file)).unwrap();
        let mut fenced = false;
        for (i, line) in guide.lines().enumerate() {
            if line.starts_with("```") {
                fenced = !fenced;
                continue;
            }
            let context = || format!("{file}:{} {line}", i + 1);
            let mut commands = Vec::new();
            if fenced {
                if let Some(command) = line
                    .strip_prefix("s2 ")
                    .or_else(|| (line == "s2").then_some(""))
                {
                    commands.push(command);
                } else if let Some((_, tail)) = line.split_once("--data-urlencode \"c=") {
                    commands.push(tail.split_once('"').unwrap().0);
                }
            } else {
                for code in line.split('`').skip(1).step_by(2) {
                    if let Some(cmd) = code.strip_prefix("s2 ") {
                        // Supply a real target for the two generic discovery examples.
                        commands.push(match cmd {
                            "describe <path>" => "describe service",
                            "explain <target>" => "explain service",
                            other => other,
                        });
                    } else if let Some(cmd) = code.strip_prefix("GET /api/v1/s2?c=") {
                        if cmd != "..." {
                            commands.push(cmd);
                        }
                    } else if code.starts_with("get ")
                        || code.starts_with("watch ")
                        || code.starts_with("plan set ")
                        || [" plan ", " do ", " where "]
                            .iter()
                            .any(|op| code.contains(op))
                    {
                        commands.push(code);
                    }
                }
            }
            if let Some((_, tail)) = line.split_once("\"cmd\":\"") {
                commands.push(tail.split_once('"').unwrap().0);
            }
            for command in commands {
                let argv = s2_engine::tokenize_command_str(&command.replace("%20", " ")).unwrap();
                if is_version_request(&argv) {
                    checked += 1;
                    continue;
                }
                // History has its own dispatcher. Parse its subject without opening a database.
                let argv = match argv.as_slice() {
                    [head, record, rest @ ..] if head == "history" && record == "record" => rest,
                    [head, rest @ ..] if head == "history" => rest,
                    other => other,
                };
                let (opts, action) =
                    parse_cli_args(argv).unwrap_or_else(|e| panic!("{} {e:?}", context()));
                if let CliAction::Execute { mut tokens } = action {
                    if opts.in_path.is_some() {
                        tokens.push("-".into());
                    }
                    parse_tokens(&tokens).unwrap_or_else(|e| panic!("{} {e}", context()));
                }
                checked += 1;
            }
        }
    }
    assert!(checked > 0);
    println!("Parsed {checked} guide commands");
}

#[tokio::test]
async fn selection_exit_codes_follow_the_fixed_receipt() {
    let engine = fixture_engine();
    // An empty live selection is successful. A live installation on the
    // immutable fixture leaves a suggestion behind and must fail.
    for (subject, filter, mode, verb, disposition, expected) in [
        (
            "service.inventory",
            "id=Spooler",
            "plan",
            "restart",
            "preview",
            ExitCode::SUCCESS,
        ),
        (
            "service.inventory",
            "id=absent",
            "do",
            "restart",
            "complete",
            ExitCode::SUCCESS,
        ),
        (
            "suggestions",
            "installable=true",
            "plan",
            "install",
            "preview",
            ExitCode::SUCCESS,
        ),
        (
            "suggestions",
            "installable=true",
            "do",
            "install",
            "failed",
            ExitCode::FAILURE,
        ),
    ] {
        let mut out = vec![];
        let mut err = vec![];
        let code = execute_and_emit(
            &engine,
            &args(&[subject, "where", filter, mode, verb]),
            CliOptions {
                json: true,
                ..CliOptions::default()
            },
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, expected, "{}", String::from_utf8_lossy(&err));
        let json: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(json["kind"], "selection_action_receipt");
        assert_eq!(json["disposition"], disposition);
    }
}
