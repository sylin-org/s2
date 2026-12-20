#![forbid(unsafe_code)]

mod mcp;
mod render;

use futures_util::StreamExt;
use s2_engine::{PlatformAdapter, S2Engine, S2Response, WatchSpec, assemble_machine_card};
use s2_fleet::{MdnsAdvertiser, MdnsFleetProvider};
use s2_spec::CardMode;
use s2_web::ServeOptions;
use std::io::{self, ErrorKind, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

fn native_adapter() -> Arc<dyn PlatformAdapter> {
    #[cfg(windows)]
    {
        Arc::new(s2_adapter_windows::WindowsAdapter::new())
    }
    #[cfg(target_os = "linux")]
    {
        Arc::new(s2_adapter_linux::LinuxAdapter::new())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Arc::new(s2_engine::FixtureAdapter)
    }
}

fn native_engine() -> S2Engine {
    S2Engine::with_fleet(native_adapter(), Arc::new(MdnsFleetProvider::new()))
}

const DEFAULT_SERVE_PORT: u16 = 7722;
const MDNS_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CliOptions {
    json: bool,
    compact: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CliAction {
    Serve {
        addr: SocketAddr,
        read_only: bool,
        no_mdns: bool,
    },
    ServeHelp,
    Mcp,
    McpHelp,
    Execute { tokens: Vec<String> },
}

#[tokio::main]
async fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    run_cli(&raw_args).await
}

async fn run_cli(raw_args: &[String]) -> ExitCode {
    let (opts, action) = match parse_cli_args(raw_args) {
        Ok(parsed) => parsed,
        Err((msg, hint)) => {
            let formatted = render::render_cli_error(&msg, hint.as_deref(), false, false);
            let _ = writeln!(io::stderr(), "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    match action {
        CliAction::ServeHelp => {
            let _ = writeln!(
                io::stdout(),
                "Usage: s2 serve [--bind <host:port>] [--port <port>] [--read-only] [--no-mdns]\n\n\
                 Options:\n  \
                   --bind <addr>      Socket address to bind (default: 127.0.0.1:{DEFAULT_SERVE_PORT})\n  \
                   --port, -p <port>  TCP port to listen on (overrides bind port; default: {DEFAULT_SERVE_PORT})\n  \
                   --read-only, --ro  Block live mutations (allow --dry-run) and advertise mode=ro via mDNS\n  \
                   --no-mdns          Disable LAN mDNS (_s2._tcp.local.) MachineCard advertising"
            );
            ExitCode::SUCCESS
        }
        CliAction::Serve {
            addr,
            read_only,
            no_mdns,
        } => {
            let engine = Arc::new(native_engine());
            let serve_opts = ServeOptions { read_only };
            let card_mode = if read_only { CardMode::Ro } else { CardMode::Rw };

            let mdns_handle = if no_mdns {
                eprintln!("s2 mDNS advertising disabled (--no-mdns)");
                None
            } else {
                start_mdns_background(Arc::clone(&engine), card_mode, addr.port()).await
            };

            let serve_result = s2_web::serve_with_options(engine, addr, serve_opts).await;

            if let Some((stop_tx, handle)) = mdns_handle {
                let _ = stop_tx.send(());
                let _ = handle.await;
            }

            match serve_result {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let formatted = render::render_cli_error(
                        &format!("failed to serve web ingest on {addr}: {err}"),
                        Some("Verify the port is available or specify `--port <port>` / `--bind <addr>`."),
                        opts.json,
                        opts.compact,
                    );
                    let _ = writeln!(io::stderr(), "{formatted}");
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::McpHelp => {
            let _ = writeln!(
                io::stdout(),
                "Usage: s2 mcp\n\n\
                 Runs the 2-tool Model Context Protocol (MCP) JSON-RPC 2.0 server over stdin/stdout\n\
                 exposing `s2_discover` and `s2_exec`."
            );
            ExitCode::SUCCESS
        }
        CliAction::Mcp => {
            let engine = native_engine();
            match mcp::run_mcp_stdio(&engine) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let formatted = render::render_cli_error(
                        &format!("mcp stdio transport failed: {err}"),
                        None,
                        opts.json,
                        opts.compact,
                    );
                    let _ = writeln!(io::stderr(), "{formatted}");
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::Execute { tokens } => {
            let engine = Arc::new(native_engine());
            let mut stdout = io::stdout();
            let mut stderr = io::stderr();
            execute_and_emit(&engine, &tokens, opts, &mut stdout, &mut stderr).await
        }
    }
}

/// Parses global CLI formatting flags (`--json`, `--compact`) anywhere in `argv` and
/// dispatches either `s2 serve ...` or an `S2Engine` token invocation.
fn parse_cli_args(raw_args: &[String]) -> Result<(CliOptions, CliAction), (String, Option<String>)> {
    let mut opts = CliOptions::default();
    let mut tokens = Vec::with_capacity(raw_args.len());

    for arg in raw_args {
        match arg.as_str() {
            "--json" => opts.json = true,
            "--compact" => opts.compact = true,
            _ => tokens.push(arg.clone()),
        }
    }

    if let Some(first) = tokens.first() {
        if first.eq_ignore_ascii_case("serve") {
            let action = parse_serve_args(&tokens[1..])?;
            return Ok((opts, action));
        }
        if first.eq_ignore_ascii_case("mcp") {
            let action = parse_mcp_args(&tokens[1..])?;
            return Ok((opts, action));
        }
    }

    Ok((opts, CliAction::Execute { tokens }))
}

fn parse_mcp_args(args: &[String]) -> Result<CliAction, (String, Option<String>)> {
    if args.is_empty() {
        return Ok(CliAction::Mcp);
    }
    if args.len() == 1 && (args[0] == "-h" || args[0] == "--help") {
        return Ok(CliAction::McpHelp);
    }
    Err((
        format!("unexpected argument `{}` for `s2 mcp`", args[0]),
        Some("Usage: `s2 mcp` (communicates via newline-delimited JSON-RPC 2.0 over stdin/stdout)".into()),
    ))
}

fn parse_serve_args(args: &[String]) -> Result<CliAction, (String, Option<String>)> {
    let mut bind_addr: Option<SocketAddr> = None;
    let mut port_override: Option<u16> = None;
    let mut read_only = false;
    let mut no_mdns = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-h" || arg == "--help" {
            return Ok(CliAction::ServeHelp);
        } else if arg == "--bind" {
            let Some(val) = args.get(i + 1) else {
                return Err((
                    "missing value for `--bind`".into(),
                    Some(format!("Example: `s2 serve --bind 127.0.0.1:{DEFAULT_SERVE_PORT}`")),
                ));
            };
            bind_addr = Some(parse_socket_addr(val)?);
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--bind=") {
            bind_addr = Some(parse_socket_addr(val)?);
            i += 1;
        } else if arg == "--port" || arg == "-p" {
            let Some(val) = args.get(i + 1) else {
                return Err((
                    format!("missing value for `{arg}`"),
                    Some(format!("Example: `s2 serve --port {DEFAULT_SERVE_PORT}`")),
                ));
            };
            port_override = Some(parse_port(val)?);
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--port=") {
            port_override = Some(parse_port(val)?);
            i += 1;
        } else if arg == "--read-only" || arg == "--ro" {
            read_only = true;
            i += 1;
        } else if arg == "--no-mdns" {
            no_mdns = true;
            i += 1;
        } else {
            return Err((
                format!("unexpected argument `{arg}` for `s2 serve`"),
                Some(format!(
                    "Usage: `s2 serve [--bind 127.0.0.1:{DEFAULT_SERVE_PORT}] [--port <port>] [--read-only] [--no-mdns]`"
                )),
            ));
        }
    }

    let addr = match (bind_addr, port_override) {
        (Some(mut addr), Some(p)) => {
            addr.set_port(p);
            addr
        }
        (Some(addr), None) => addr,
        (None, Some(p)) => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), p),
        (None, None) => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_SERVE_PORT),
    };

    Ok(CliAction::Serve {
        addr,
        read_only,
        no_mdns,
    })
}

/// Starts LAN mDNS (`_s2._tcp.local.`) advertising for `engine` and spawns a 60s refresh
/// task that strictly only re-announces when `(card.health, card.anomalies)` changes.
async fn start_mdns_background(
    engine: Arc<S2Engine>,
    mode: CardMode,
    port: u16,
) -> Option<(tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<()>)> {
    let init_engine = Arc::clone(&engine);
    let init_result = tokio::task::spawn_blocking(move || {
        let card = assemble_machine_card(init_engine.adapter().as_ref(), mode, u64::from(port))?;
        let advertiser = MdnsAdvertiser::start(&card, port)?;
        Ok::<_, s2_engine::S2Error>((card, advertiser))
    })
    .await;

    let (initial_card, advertiser) = match init_result {
        Ok(Ok(pair)) => pair,
        Ok(Err(err)) => {
            eprintln!(
                "warning: mDNS advertising unavailable ({err}); continuing HTTP server without mDNS"
            );
            return None;
        }
        Err(err) => {
            eprintln!(
                "warning: mDNS startup task failed ({err}); continuing HTTP server without mDNS"
            );
            return None;
        }
    };

    eprintln!(
        "s2 mDNS advertising {} (mode={}, health={}, anomalies={})",
        advertiser.fullname(),
        mode.as_str(),
        initial_card.health.as_str(),
        initial_card.anomalies
    );

    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    let initial_state = (initial_card.health, initial_card.anomalies);

    let handle = tokio::spawn(async move {
        let mut advertiser = advertiser;
        let mut last_state = initial_state;
        let mut ticker = tokio::time::interval(MDNS_REFRESH_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await; // consume immediate initial tick

        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                _ = ticker.tick() => {
                    let refresh_engine = Arc::clone(&engine);
                    let refreshed = tokio::task::spawn_blocking(move || {
                        assemble_machine_card(
                            refresh_engine.adapter().as_ref(),
                            mode,
                            u64::from(port),
                        )
                    })
                    .await;

                    if let Ok(Ok(new_card)) = refreshed {
                        let new_state = (new_card.health, new_card.anomalies);
                        if new_state != last_state {
                            match advertiser.update(&new_card) {
                                Ok(()) => {
                                    last_state = new_state;
                                }
                                Err(err) => {
                                    eprintln!("warning: failed to refresh mDNS MachineCard: {err}");
                                }
                            }
                        }
                    }
                }
            }
        }

        let _ = tokio::task::spawn_blocking(move || advertiser.shutdown()).await;
    });

    Some((stop_tx, handle))
}

fn parse_socket_addr(raw: &str) -> Result<SocketAddr, (String, Option<String>)> {
    raw.parse::<SocketAddr>().map_err(|err| {
        (
            format!("invalid `--bind` address `{raw}`: {err}"),
            Some(format!(
                "Provide `<ip>:<port>`, e.g. `127.0.0.1:{DEFAULT_SERVE_PORT}` or `0.0.0.0:8080`."
            )),
        )
    })
}

fn parse_port(raw: &str) -> Result<u16, (String, Option<String>)> {
    raw.parse::<u16>().map_err(|err| {
        (
            format!("invalid `--port` value `{raw}`: {err}"),
            Some("Provide a TCP port number between 0 and 65535.".into()),
        )
    })
}

async fn execute_and_emit<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    tokens: &[String],
    opts: CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    let response = match engine.execute_tokens(tokens) {
        Ok(resp) => resp,
        Err(err) => {
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    emit_response(engine, response, opts, stdout, stderr).await
}

fn contains_watch(resp: &S2Response) -> bool {
    match resp {
        S2Response::WatchRequired(_) => true,
        S2Response::Batch { results, .. } => results.iter().any(contains_watch),
        _ => false,
    }
}

async fn emit_response<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    response: S2Response,
    opts: CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    match response {
        S2Response::WatchRequired(spec) => stream_watch_ndjson(engine, spec, opts, stdout, stderr).await,
        S2Response::Batch { mode, results } if results.iter().any(contains_watch) => {
            let _ = mode;
            for step in results {
                match step {
                    S2Response::WatchRequired(spec) => {
                        let code = stream_watch_ndjson(engine, spec, opts, stdout, stderr).await;
                        if code != ExitCode::SUCCESS {
                            return code;
                        }
                    }
                    other => {
                        let line = if opts.json {
                            // Keep stream NDJSON-compatible when mixing receipts with watch events.
                            render::render_json(&other, true)
                        } else {
                            render::render_response(&other)
                        };
                        if !write_and_flush(stdout, &line) {
                            return ExitCode::SUCCESS;
                        }
                    }
                }
            }
            ExitCode::SUCCESS
        }
        other => {
            let rendered = if opts.json {
                render::render_json(&other, opts.compact)
            } else {
                render::render_response(&other)
            };
            let _ = write_and_flush(stdout, &rendered);
            ExitCode::SUCCESS
        }
    }
}

async fn stream_watch_ndjson<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    spec: WatchSpec,
    opts: CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    let mut stream = engine.watch(spec);
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => {
                let line = render::render_stream_event_ndjson(&event);
                if !write_and_flush(stdout, &line) {
                    // Downstream pipe closed (e.g. `| head -n 1`); exit cleanly.
                    return ExitCode::SUCCESS;
                }
            }
            Err(err) => {
                let formatted = render::render_error(&err, opts.json, opts.compact);
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

/// Writes `line` followed by a newline and flushes immediately.
/// Returns `false` if the sink closed with `BrokenPipe`.
fn write_and_flush<W: Write>(out: &mut W, line: &str) -> bool {
    if let Err(err) = writeln!(out, "{line}") {
        return err.kind() != ErrorKind::BrokenPipe;
    }
    if let Err(err) = out.flush() {
        return err.kind() != ErrorKind::BrokenPipe;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use s2_engine::FixtureAdapter;
    use serde_json::Value;

    fn args(slice: &[&str]) -> Vec<String> {
        slice.iter().map(|s| (*s).to_owned()).collect()
    }

    fn fixture_engine() -> Arc<S2Engine> {
        Arc::new(S2Engine::new(Arc::new(FixtureAdapter)))
    }

    #[test]
    fn parses_global_flags_anywhere_in_argv() {
        let (opts, action) =
            parse_cli_args(&args(&["this", "--json", "services", "--compact", "take", "5"]))
                .unwrap();
        assert_eq!(
            opts,
            CliOptions {
                json: true,
                compact: true
            }
        );
        assert_eq!(
            action,
            CliAction::Execute {
                tokens: args(&["this", "services", "take", "5"])
            }
        );
    }

    #[test]
    fn parses_serve_defaults_bind_port_read_only_and_no_mdns() {
        let (_, act_default) = parse_cli_args(&args(&["serve"])).unwrap();
        assert_eq!(
            act_default,
            CliAction::Serve {
                addr: "127.0.0.1:7722".parse().unwrap(),
                read_only: false,
                no_mdns: false,
            }
        );

        let (_, act_port) = parse_cli_args(&args(&["serve", "--port", "8088"])).unwrap();
        assert_eq!(
            act_port,
            CliAction::Serve {
                addr: "127.0.0.1:8088".parse().unwrap(),
                read_only: false,
                no_mdns: false,
            }
        );

        let (_, act_bind_override) = parse_cli_args(&args(&[
            "serve",
            "--bind",
            "0.0.0.0:7722",
            "--port=9001",
            "--read-only",
            "--no-mdns",
        ]))
        .unwrap();
        assert_eq!(
            act_bind_override,
            CliAction::Serve {
                addr: "0.0.0.0:9001".parse().unwrap(),
                read_only: true,
                no_mdns: true,
            }
        );

        let (_, act_ro_short) =
            parse_cli_args(&args(&["serve", "--ro", "-p", "7733"])).unwrap();
        assert_eq!(
            act_ro_short,
            CliAction::Serve {
                addr: "127.0.0.1:7733".parse().unwrap(),
                read_only: true,
                no_mdns: false,
            }
        );

        let (_, act_help) = parse_cli_args(&args(&["serve", "--help"])).unwrap();
        assert_eq!(act_help, CliAction::ServeHelp);

        assert!(parse_cli_args(&args(&["serve", "--port", "notanumber"])).is_err());
        assert!(parse_cli_args(&args(&["serve", "--bogus"])).is_err());
    }

    #[test]
    fn parses_mcp_subcommand() {
        let (_, act) = parse_cli_args(&args(&["mcp"])).unwrap();
        assert_eq!(act, CliAction::Mcp);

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
            &args(&["this", "services", "where", "status=up", "count"]),
            CliOptions {
                json: true,
                compact: true,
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
            },
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, ExitCode::FAILURE);
        assert!(out.is_empty());
        let err_json: Value = serde_json::from_str(std::str::from_utf8(&err).unwrap().trim())
            .expect("valid JSON error");
        assert_eq!(err_json["kind"], "unknown_domain");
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
                "this", "watch", "services", "where", "status=up", "take", "2", "within", "2s",
                "every", "20ms",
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
            assert_eq!(ev["domain"], "services");
            assert_eq!(ev["event"], "snapshot");
        }

        // Sequential `then` batch ending in WatchRequired prints earlier step then streams watch NDJSON!
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&[
                "this", "services", "where", "status=up", "count", "then", "watch", "services",
                "where", "status=up", "take", "1", "within", "2s", "every", "20ms",
            ]),
            CliOptions {
                json: true,
                compact: true,
            },
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(err.is_empty());
        let stdout_str = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = stdout_str.lines().collect();
        assert_eq!(lines.len(), 2, "expected step 1 receipt + 1 watch event: {stdout_str}");
        let step1: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(step1["kind"], "scalar_count");
        let step2_ev: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(step2_ev["domain"], "services");
        assert_eq!(step2_ev["event"], "snapshot");
    }
}
