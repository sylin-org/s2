#![forbid(unsafe_code)]

mod koi_lifecycle;
mod mcp;
mod render;
mod setup;

use futures_util::StreamExt;
use s2_engine::{
    PipelineSpec, PlatformAdapter, S2Command, S2Engine, S2OutputFormat, S2Response, WatchSpec,
    WireFormat, assemble_machine_card, parse_tokens,
};
use s2_fleet::http_client;
use s2_fleet::{MdnsAdvertiser, MdnsFleetProvider};
use s2_spec::{
    CanonicalDomain, CapabilityPolicy, CardMode, KoiSpaceSummary, NamespacePath, NamespaceValue,
    PolicyPosture,
};
use s2_web::ServeOptions;
use serde_json::json;
use std::io::{self, BufWriter, ErrorKind, IsTerminal, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn ensure_supported_os() -> Result<(), String> {
    #[cfg(any(windows, target_os = "linux", target_os = "freebsd"))]
    {
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "freebsd")))]
    {
        if std::env::var_os("S2_ALLOW_FIXTURE").is_some() {
            return Ok(());
        }
        Err(format!(
            "unsupported operating system `{}`: S² currently ships native adapters for Windows, Linux, and FreeBSD (macOS is planned). Set `S2_ALLOW_FIXTURE=1` only if you intentionally want simulated fixture data.",
            std::env::consts::OS
        ))
    }
}

fn native_adapter() -> Arc<dyn PlatformAdapter> {
    #[cfg(windows)]
    {
        Arc::new(s2_adapter_windows::WindowsAdapter::new())
    }
    #[cfg(target_os = "linux")]
    {
        Arc::new(s2_adapter_linux::LinuxAdapter::new())
    }
    #[cfg(target_os = "freebsd")]
    {
        Arc::new(s2_adapter_freebsd::FreeBsdAdapter::new())
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "freebsd")))]
    {
        Arc::new(s2_engine::FixtureAdapter)
    }
}

fn build_policy_with_posture_override(posture: Option<PolicyPosture>) -> CapabilityPolicy {
    let mut policy = CapabilityPolicy::load_or_default();
    if let Some(p) = posture {
        let preset = CapabilityPolicy::for_posture(p);
        policy.posture = preset.posture;
        policy.defaults = preset.defaults;
    }
    policy
}

fn native_engine_with_koi(enable_koi: bool, posture: Option<PolicyPosture>) -> S2Engine {
    let fleet = if enable_koi {
        MdnsFleetProvider::new()
    } else {
        MdnsFleetProvider::new().with_koi_url(None)
    };
    let policy = build_policy_with_posture_override(posture);
    S2Engine::with_fleet_and_policy(native_adapter(), Arc::new(fleet), policy)
}

fn native_engine() -> S2Engine {
    native_engine_with_koi(true, None)
}

const DEFAULT_SERVE_PORT: u16 = 7722;
const MDNS_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct CliOptions {
    json: bool,
    compact: bool,
    out_path: Option<String>,
    in_path: Option<String>,
    raw: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CliAction {
    Serve {
        addr: SocketAddr,
        read_only: bool,
        locked: bool,
        posture: Option<PolicyPosture>,
        no_mdns: bool,
        no_koi: bool,
    },
    ServeHelp,
    ServeProtected {
        socket: String,
        fqdn: String,
        koi_uid: u32,
        read_only: bool,
    },
    Launch {
        addr: SocketAddr,
        read_only: bool,
        locked: bool,
        posture: Option<PolicyPosture>,
        no_mdns: bool,
        no_koi: bool,
        foreground: bool,
        no_open: bool,
    },
    LaunchHelp,
    Mcp {
        read_only: bool,
        posture: Option<PolicyPosture>,
    },
    McpHelp,
    Setup(setup::SetupOptions),
    SetupHelp,
    Execute { tokens: Vec<String> },
}

#[tokio::main]
async fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    run_cli(&raw_args).await
}

async fn run_cli(raw_args: &[String]) -> ExitCode {
    if let Err(msg) = ensure_supported_os() {
        let formatted = render::render_cli_error(&msg, None, false, false);
        let _ = writeln!(io::stderr(), "{formatted}");
        return ExitCode::FAILURE;
    }

    let (opts, action) = match parse_cli_args(raw_args) {
        Ok(parsed) => parsed,
        Err((msg, hint)) => {
            let formatted = render::render_cli_error(&msg, hint.as_deref(), false, false);
            let _ = writeln!(io::stderr(), "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    match action {
        CliAction::ServeProtected { socket, fqdn, koi_uid, read_only } => {
            run_protected(&socket, &fqdn, koi_uid, read_only).await
        }
        CliAction::ServeHelp => {
            let _ = writeln!(
                io::stdout(),
                "Usage: s2 serve [--bind <host:port>] [--port <port>] [--read-only] [--locked] [--posture <local_only|trusted_mesh|mesh_ops|open_lan_read>] [--no-mdns] [--no-koi]\n\n\
                 Linux private listener: s2 serve-protected <socket> <fqdn> <koi-uid> [--read-only]\n\n\
                 Options:\n  \
                   --bind <addr>      Socket address to bind (default: 127.0.0.1:{DEFAULT_SERVE_PORT})\n  \
                   --port, -p <port>  TCP port to listen on (overrides bind port; default: {DEFAULT_SERVE_PORT})\n  \
                   --read-only, --ro  Block live mutations (allow --dry-run) and advertise mode=ro via mDNS\n  \
                   --locked           Start with the runtime safety lock engaged (toggleable from localhost only)\n  \
                   --posture <name>   Override capability posture (local_only | trusted_mesh | mesh_ops | open_lan_read)\n  \
                   --no-mdns          Disable LAN mDNS (_s2._tcp.local.) MachineCard advertising (automatically skipped on loopback binds)\n  \
                   --no-koi           Disable opportunistic Koi route/offer/readiness integration\n\n\
                 Unified API:\n  \
                   GET  /api/v1/s2?c=card | packages | get%20update | watch%20update\n  \
                   POST /api/v1/s2  {{\"c\": \"fleet/all run update.run --dry-run\"}}"
            );
            ExitCode::SUCCESS
        }
        CliAction::Serve {
            addr,
            read_only,
            locked,
            posture,
            no_mdns,
            no_koi,
        } => {
            let serve_opts = ServeOptions {
                read_only,
                initial_locked: locked,
            };
            run_serve(addr, serve_opts, posture, no_mdns, no_koi, opts).await
        }
        CliAction::LaunchHelp => {
            let _ = writeln!(
                io::stdout(),
                "Usage: s2 launch [--bind <host:port>] [--port <port>] [--read-only] [--locked] [--posture <local_only|trusted_mesh|mesh_ops|open_lan_read>] [--no-mdns] [--no-koi] [--foreground] [--no-open]\n\n\
                 Starts the S² web console (or reuses an already-running instance on the target port)\n\
                 and opens it in your default browser.\n\n\
                 Options:\n  \
                   --bind <addr>       Socket address to bind (default: 127.0.0.1:{DEFAULT_SERVE_PORT})\n  \
                   --port, -p <port>   TCP port to listen on (overrides bind port; default: {DEFAULT_SERVE_PORT})\n  \
                   --read-only, --ro   Block live mutations (allow --dry-run) and advertise mode=ro via mDNS\n  \
                   --locked            Start with the runtime safety lock engaged (toggleable from localhost only)\n  \
                   --posture <name>    Override capability posture (local_only | trusted_mesh | mesh_ops | open_lan_read)\n  \
                   --no-mdns           Disable LAN mDNS (_s2._tcp.local.) MachineCard advertising (automatically skipped on loopback binds)\n  \
                   --no-koi            Disable opportunistic Koi route/offer/readiness integration\n  \
                   --foreground, -f    Keep server attached in the foreground instead of detaching\n  \
                   --no-open           Start/check the server without opening a browser tab"
            );
            ExitCode::SUCCESS
        }
        CliAction::Launch {
            addr,
            read_only,
            locked,
            posture,
            no_mdns,
            no_koi,
            foreground,
            no_open,
        } => {
            let serve_opts = ServeOptions {
                read_only,
                initial_locked: locked,
            };
            run_launch(
                addr,
                serve_opts,
                posture,
                no_mdns,
                no_koi,
                foreground,
                no_open,
                opts,
            )
            .await
        }
        CliAction::McpHelp => {
            let _ = writeln!(
                io::stdout(),
                "Usage: s2 mcp [--read-only] [--posture <local_only|trusted_mesh|mesh_ops|open_lan_read>]\n\n\
                 Runs the 2-tool Model Context Protocol (MCP) JSON-RPC 2.0 server over stdin/stdout\n\
                 exposing `s2_discover` and `s2_exec`.\n\n\
                 Options:\n  \
                   --read-only, --ro  Block live mutations via s2_exec (allow --dry-run plans) and set readOnlyHint=true\n  \
                   --posture <name>   Override capability posture (local_only | trusted_mesh | mesh_ops | open_lan_read)"
            );
            ExitCode::SUCCESS
        }
        CliAction::Mcp { read_only, posture } => {
            let engine = native_engine_with_koi(true, posture);
            match mcp::run_mcp_stdio_with_options(&engine, mcp::McpOptions { read_only }) {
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
        CliAction::SetupHelp => {
            let _ = writeln!(io::stdout(), "{}", setup::setup_help_text());
            ExitCode::SUCCESS
        }
        CliAction::Setup(setup_opts) => {
            let engine = native_engine();
            setup::run_setup(&engine, &setup_opts, opts.json, opts.compact)
        }
        CliAction::Execute { tokens } => {
            // Only direct CLI invocations may use the operator's local viewer.
            let fleet = MdnsFleetProvider::new().with_viewer_from_env();
            let engine = Arc::new(S2Engine::with_fleet_and_policy(
                native_adapter(),
                Arc::new(fleet),
                build_policy_with_posture_override(None),
            ));
            let mut stdout = io::stdout();
            let mut stderr = io::stderr();
            let stdout_is_tty = stdout.is_terminal();
            execute_and_emit_with_tty(&engine, &tokens, opts, &mut stdout, &mut stderr, stdout_is_tty)
                .await
        }
    }
}

/// Parses global CLI formatting and blob I/O flags (`--json`, `--compact`, `--out`, `--in`, `--raw`)
/// anywhere in `argv` and dispatches `s2 serve`, `s2 launch`, `s2 mcp`, `s2 setup`, or an `S2Engine` invocation.
fn parse_cli_args(raw_args: &[String]) -> Result<(CliOptions, CliAction), (String, Option<String>)> {
    let mut opts = CliOptions::default();
    let mut tokens = Vec::with_capacity(raw_args.len());

    let mut i = 0;
    while i < raw_args.len() {
        let arg = raw_args[i].as_str();
        if arg == "--json" {
            opts.json = true;
            i += 1;
        } else if arg == "--compact" {
            opts.compact = true;
            i += 1;
        } else if arg == "--raw" {
            opts.raw = true;
            i += 1;
        } else if arg == "--out" {
            let Some(val) = raw_args.get(i + 1) else {
                return Err((
                    "missing value for `--out`".into(),
                    Some("Example: `s2 get clipboard image/png --out shot.png`".into()),
                ));
            };
            if val.is_empty() {
                return Err((
                    "empty value for `--out`".into(),
                    Some("Example: `s2 get clipboard image/png --out shot.png`".into()),
                ));
            }
            opts.out_path = Some(val.clone());
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--out=") {
            if val.is_empty() {
                return Err((
                    "empty value for `--out=`".into(),
                    Some("Example: `s2 get clipboard image/png --out=shot.png`".into()),
                ));
            }
            opts.out_path = Some(val.to_owned());
            i += 1;
        } else if arg == "--in" {
            let Some(val) = raw_args.get(i + 1) else {
                return Err((
                    "missing value for `--in`".into(),
                    Some("Example: `s2 set clipboard --in shot.png` or `--in -` for stdin".into()),
                ));
            };
            if val.is_empty() {
                return Err((
                    "empty value for `--in`".into(),
                    Some("Example: `s2 set clipboard --in shot.png` or `--in -` for stdin".into()),
                ));
            }
            opts.in_path = Some(val.clone());
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--in=") {
            if val.is_empty() {
                return Err((
                    "empty value for `--in=`".into(),
                    Some("Example: `s2 set clipboard --in=shot.png` or `--in=-` for stdin".into()),
                ));
            }
            opts.in_path = Some(val.to_owned());
            i += 1;
        } else {
            tokens.push(raw_args[i].clone());
            i += 1;
        }
    }

    if let Some(first) = tokens.first() {
        if first.eq_ignore_ascii_case("serve-protected") {
            let usage = "Usage: s2 serve-protected <socket> <fqdn> <koi-uid> [--read-only]";
            if matches!(tokens.get(1).map(String::as_str), Some("-h" | "--help")) {
                return Ok((opts, CliAction::ServeHelp));
            }
            if !(tokens.len() == 4 || (tokens.len() == 5 && tokens[4] == "--read-only")) {
                return Err((usage.into(), None));
            }
            let koi_uid = tokens[3].parse::<u32>().ok().filter(|id| *id != u32::MAX)
                .ok_or_else(|| ("Expected numeric Koi UID".into(), Some(usage.into())))?;
            return Ok((opts, CliAction::ServeProtected {
                socket: tokens[1].clone(),
                fqdn: tokens[2].clone(),
                koi_uid,
                read_only: tokens.len() == 5,
            }));
        }
        if first.eq_ignore_ascii_case("serve") {
            let action = parse_serve_args(&tokens[1..])?;
            return Ok((opts, action));
        }
        if first.eq_ignore_ascii_case("launch") {
            let action = parse_launch_args(&tokens[1..])?;
            return Ok((opts, action));
        }
        if first.eq_ignore_ascii_case("mcp") {
            let action = parse_mcp_args(&tokens[1..])?;
            return Ok((opts, action));
        }
        if first.eq_ignore_ascii_case("setup") {
            let action = match setup::parse_setup_args(&tokens[1..])? {
                setup::SetupAction::Help => CliAction::SetupHelp,
                setup::SetupAction::Run(setup_opts) => CliAction::Setup(setup_opts),
            };
            return Ok((opts, action));
        }
    }

    Ok((opts, CliAction::Execute { tokens }))
}

fn parse_mcp_args(args: &[String]) -> Result<CliAction, (String, Option<String>)> {
    let mut read_only = false;
    let mut posture: Option<PolicyPosture> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-h" || arg == "--help" {
            return Ok(CliAction::McpHelp);
        } else if arg == "--read-only" || arg == "--ro" {
            read_only = true;
            i += 1;
        } else if arg == "--posture" {
            let Some(val) = args.get(i + 1) else {
                return Err((
                    "missing value for `--posture`".into(),
                    Some(
                        "Supported postures: `local_only`, `trusted_mesh`, `mesh_ops` (`trusted_mesh_ops`), `open_lan_read`."
                            .into(),
                    ),
                ));
            };
            posture = Some(parse_posture_arg(val)?);
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--posture=") {
            posture = Some(parse_posture_arg(val)?);
            i += 1;
        } else {
            return Err((
                format!("unexpected argument `{arg}` for `s2 mcp`"),
                Some(
                    "Usage: `s2 mcp [--read-only] [--posture <local_only|trusted_mesh|mesh_ops|open_lan_read>]`"
                        .into(),
                ),
            ));
        }
    }

    Ok(CliAction::Mcp { read_only, posture })
}

fn parse_posture_arg(raw: &str) -> Result<PolicyPosture, (String, Option<String>)> {
    PolicyPosture::parse_str(raw).ok_or_else(|| {
        (
            format!("invalid value `{raw}` for `--posture`"),
            Some(
                "Supported postures: `local_only`, `trusted_mesh`, `mesh_ops` (`trusted_mesh_ops`), `open_lan_read`."
                    .into(),
            ),
        )
    })
}

fn parse_serve_args(args: &[String]) -> Result<CliAction, (String, Option<String>)> {
    let mut bind_addr: Option<SocketAddr> = None;
    let mut port_override: Option<u16> = None;
    let mut read_only = false;
    let mut locked = false;
    let mut posture: Option<PolicyPosture> = None;
    let mut no_mdns = false;
    let mut no_koi = false;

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
        } else if arg == "--locked" {
            locked = true;
            i += 1;
        } else if arg == "--posture" {
            let Some(val) = args.get(i + 1) else {
                return Err((
                    "missing value for `--posture`".into(),
                    Some(
                        "Supported postures: `local_only`, `trusted_mesh`, `mesh_ops` (`trusted_mesh_ops`), `open_lan_read`."
                            .into(),
                    ),
                ));
            };
            posture = Some(parse_posture_arg(val)?);
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--posture=") {
            posture = Some(parse_posture_arg(val)?);
            i += 1;
        } else if arg == "--no-mdns" {
            no_mdns = true;
            i += 1;
        } else if arg == "--no-koi" {
            no_koi = true;
            i += 1;
        } else {
            return Err((
                format!("unexpected argument `{arg}` for `s2 serve`"),
                Some(format!(
                    "Usage: `s2 serve [--bind 127.0.0.1:{DEFAULT_SERVE_PORT}] [--port <port>] [--read-only] [--locked] [--posture <local_only|trusted_mesh|mesh_ops|open_lan_read>] [--no-mdns] [--no-koi]`"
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
        locked,
        posture,
        no_mdns,
        no_koi,
    })
}

fn parse_launch_args(args: &[String]) -> Result<CliAction, (String, Option<String>)> {
    let mut bind_addr: Option<SocketAddr> = None;
    let mut port_override: Option<u16> = None;
    let mut read_only = false;
    let mut locked = false;
    let mut posture: Option<PolicyPosture> = None;
    let mut no_mdns = false;
    let mut no_koi = false;
    let mut foreground = false;
    let mut no_open = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-h" || arg == "--help" {
            return Ok(CliAction::LaunchHelp);
        } else if arg == "--bind" {
            let Some(val) = args.get(i + 1) else {
                return Err((
                    "missing value for `--bind`".into(),
                    Some(format!("Example: `s2 launch --bind 127.0.0.1:{DEFAULT_SERVE_PORT}`")),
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
                    Some(format!("Example: `s2 launch --port {DEFAULT_SERVE_PORT}`")),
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
        } else if arg == "--locked" {
            locked = true;
            i += 1;
        } else if arg == "--posture" {
            let Some(val) = args.get(i + 1) else {
                return Err((
                    "missing value for `--posture`".into(),
                    Some(
                        "Supported postures: `local_only`, `trusted_mesh`, `mesh_ops` (`trusted_mesh_ops`), `open_lan_read`."
                            .into(),
                    ),
                ));
            };
            posture = Some(parse_posture_arg(val)?);
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--posture=") {
            posture = Some(parse_posture_arg(val)?);
            i += 1;
        } else if arg == "--no-mdns" {
            no_mdns = true;
            i += 1;
        } else if arg == "--no-koi" {
            no_koi = true;
            i += 1;
        } else if arg == "--foreground" || arg == "-f" {
            foreground = true;
            i += 1;
        } else if arg == "--no-open" {
            no_open = true;
            i += 1;
        } else {
            return Err((
                format!("unexpected argument `{arg}` for `s2 launch`"),
                Some(format!(
                    "Usage: `s2 launch [--bind 127.0.0.1:{DEFAULT_SERVE_PORT}] [--port <port>] [--read-only] [--locked] [--posture <local_only|trusted_mesh|mesh_ops|open_lan_read>] [--no-mdns] [--no-koi] [--foreground] [--no-open]`"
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

    Ok(CliAction::Launch {
        addr,
        read_only,
        locked,
        posture,
        no_mdns,
        no_koi,
        foreground,
        no_open,
    })
}

#[cfg(target_os = "linux")]
async fn run_protected(socket: &str, fqdn: &str, koi_uid: u32, read_only: bool) -> ExitCode {
    // No TCP, discovery, Koi route registration or outbound fleet execution.
    let engine = Arc::new(S2Engine::new(native_adapter()));
    engine.set_policy(CapabilityPolicy::load_or_default());
    let opts = ServeOptions { read_only, initial_locked: false };
    match s2_web::protected::serve(engine, opts, Path::new(socket), fqdn, koi_uid).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("protected listener failed: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
async fn run_protected(_: &str, _: &str, _: u32, _: bool) -> ExitCode {
    eprintln!("serve-protected requires a Linux Unix socket and peer credentials");
    ExitCode::FAILURE
}

async fn run_serve(
    addr: SocketAddr,
    serve_opts: ServeOptions,
    posture: Option<PolicyPosture>,
    no_mdns: bool,
    no_koi: bool,
    opts: CliOptions,
) -> ExitCode {
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("failed to bind {addr}: {err}");
            return ExitCode::FAILURE;
        }
    };
    let addr = listener.local_addr().unwrap_or(addr);
    let engine = Arc::new(native_engine_with_koi(!no_koi, posture));
    let card_mode = if serve_opts.read_only {
        CardMode::Ro
    } else {
        CardMode::Rw
    };

    let mdns_handle = if no_mdns {
        eprintln!("s2 mDNS advertising disabled (--no-mdns)");
        None
    } else if addr.ip().is_loopback() {
        eprintln!(
            "s2 mDNS advertising skipped on loopback bind {addr} (use --bind 0.0.0.0:{} to advertise on LAN)",
            addr.port()
        );
        None
    } else {
        start_mdns_background(Arc::clone(&engine), card_mode, addr, !no_koi).await
    };

    let mut proxy = None;
    let koi_handle = if no_koi {
        eprintln!("s2 Koi integration disabled (--no-koi)");
        None
    } else {
        // Bind the untrusted upstream before publishing it. Share the router
        // and runtime lock with the main listener, never its Local privileges.
        let Ok(raw) = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await else {
            eprintln!("failed to bind isolated Koi upstream");
            return ExitCode::FAILURE;
        };
        let proxy_port = raw.local_addr().map_or(0, |a| a.port());
        let handle = koi_lifecycle::start(Arc::clone(&engine), card_mode, addr.port(), proxy_port);
        if handle.is_some() {
            proxy = Some(raw);
        }
        handle
    };

    let bridge = s2_fleet::KoiBridge::from_env();
    let lookup: s2_web::MemberLookup = Arc::new(move || bridge.local_member());
    let serve_result = s2_web::serve_with_member(engine, listener, proxy, serve_opts, Some(lookup)).await;

    if let Some((stop_tx, handle)) = koi_handle {
        let _ = stop_tx.send(());
        let _ = handle.await;
    }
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

fn local_console_host(addr: SocketAddr) -> String {
    let ip = addr.ip();
    if ip.is_unspecified() {
        "127.0.0.1".to_owned()
    } else {
        ip.to_string()
    }
}

fn local_console_url(addr: SocketAddr) -> String {
    let host = local_console_host(addr);
    if host.contains(':') {
        format!("http://[{host}]:{}/", addr.port())
    } else {
        format!("http://{host}:{}/", addr.port())
    }
}

fn probe_running_console(addr: SocketAddr) -> Option<String> {
    let host = local_console_host(addr);
    let _: KoiSpaceSummary = http_client::http_get_json(
        &host,
        addr.port(),
        "/api/v1/koi",
        Duration::from_millis(150),
        Duration::from_millis(500),
    )
    .ok()?;
    // The ordinary HTTPS mapping is unverified. Open the local operator
    // console on this machine, independent of discovery or route publication.
    Some(local_console_url(addr))
}

fn open_browser_url(url: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }
}

fn spawn_detached_serve(
    addr: SocketAddr,
    serve_opts: ServeOptions,
    posture: Option<PolicyPosture>,
    no_mdns: bool,
    no_koi: bool,
) -> io::Result<u32> {
    let exe = std::env::current_exe()?;
    let mut cmd = Command::new(exe);
    cmd.arg("serve").arg("--bind").arg(addr.to_string());
    if serve_opts.read_only {
        cmd.arg("--read-only");
    }
    if serve_opts.initial_locked {
        cmd.arg("--locked");
    }
    if let Some(p) = posture {
        cmd.arg("--posture").arg(p.as_str());
    }
    if no_mdns {
        cmd.arg("--no-mdns");
    }
    if no_koi {
        cmd.arg("--no-koi");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }

    let child = cmd.spawn()?;
    Ok(child.id())
}

async fn wait_for_console_ready(addr: SocketAddr, timeout: Duration) -> Option<String> {
    let deadline = Instant::now() + timeout;
    loop {
        let probed = tokio::task::spawn_blocking(move || probe_running_console(addr))
            .await
            .ok()
            .flatten();
        if let Some(url) = probed {
            return Some(url);
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_launch(
    addr: SocketAddr,
    serve_opts: ServeOptions,
    posture: Option<PolicyPosture>,
    no_mdns: bool,
    no_koi: bool,
    foreground: bool,
    no_open: bool,
    opts: CliOptions,
) -> ExitCode {
    let existing = tokio::task::spawn_blocking(move || probe_running_console(addr))
        .await
        .ok()
        .flatten();

    if let Some(url) = existing {
        if !no_open && let Err(err) = open_browser_url(&url) {
            eprintln!("warning: could not launch browser ({err}); open {url} manually");
        }
        let _ = writeln!(io::stdout(), "s2 already running — opening {url}");
        return ExitCode::SUCCESS;
    }

    if foreground {
        if !no_open {
            tokio::spawn(async move {
                if let Some(url) =
                    wait_for_console_ready(addr, Duration::from_secs(10)).await
                {
                    let _ = open_browser_url(&url);
                }
            });
        }
        return run_serve(addr, serve_opts, posture, no_mdns, no_koi, opts).await;
    }

    let pid = match spawn_detached_serve(addr, serve_opts, posture, no_mdns, no_koi) {
        Ok(pid) => pid,
        Err(err) => {
            let formatted = render::render_cli_error(
                &format!("failed to spawn detached `s2 serve`: {err}"),
                Some("Try `s2 launch --foreground` to inspect startup output directly."),
                opts.json,
                opts.compact,
            );
            let _ = writeln!(io::stderr(), "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    let local_url = local_console_url(addr);
    let ready_url = wait_for_console_ready(addr, Duration::from_secs(10))
        .await
        .unwrap_or_else(|| local_url.clone());

    if !no_open && let Err(err) = open_browser_url(&ready_url) {
        eprintln!("warning: could not launch browser ({err}); open {ready_url} manually");
    }

    let _ = writeln!(io::stdout(), "s2 launched (pid {pid})");
    let _ = writeln!(io::stdout(), "  console : {ready_url}");
    if ready_url != local_url {
        let _ = writeln!(io::stdout(), "  local   : {local_url}");
    }
    ExitCode::SUCCESS
}

/// Refresh link selection separately from the more expensive card snapshot.
async fn start_mdns_background(
    engine: Arc<S2Engine>,
    mode: CardMode,
    addr: SocketAddr,
    use_koi: bool,
) -> Option<(tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<()>)> {
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        let mut advertiser: Option<MdnsAdvertiser> = None;
        let mut last_card = Instant::now();
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                _ = ticker.tick() => {}
            }
            let refresh = advertiser.is_none() || last_card.elapsed() >= MDNS_REFRESH_INTERVAL;
            if refresh { last_card = Instant::now(); }
            let source = Arc::clone(&engine);
            let old = advertiser.as_ref().and_then(MdnsAdvertiser::address);
            let result = tokio::task::spawn_blocking(move || {
                let card = if refresh {
                    match assemble_machine_card(source.adapter().as_ref(),mode,u64::from(addr.port())) {
                        Ok(card) => Some(card),
                        Err(err) => {eprintln!("warning: mDNS card unavailable: {err}"); None}
                    }
                } else {None};
                if let Some(mut adv) = advertiser {
                    if let Err(err) = adv.reconcile(card.as_ref()) {
                        eprintln!("warning: mDNS refresh failed: {err}");
                    }
                    Some(adv)
                } else {
                    let bridge = use_koi.then(s2_fleet::KoiBridge::from_env);
                    MdnsAdvertiser::start_on(&card?,addr,bridge).map_err(|err| {
                        eprintln!("warning: mDNS startup failed: {err}");
                    }).ok()
                }
            }).await;
            advertiser = result.unwrap_or_default();
            let current = advertiser.as_ref().and_then(MdnsAdvertiser::address);
            if old != current {
                match current {
                    Some(ip) => eprintln!("s2 mDNS advertising on {ip}"),
                    None => eprintln!("s2 mDNS withdrawn, waiting for a usable link"),
                }
            }
        }
        let _ = tokio::task::spawn_blocking(move || drop(advertiser)).await;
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

fn infer_mime_from_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("bmp") => "image/bmp",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("tiff" | "tif") => "image/tiff",
        Some("html" | "htm") => "text/html",
        Some("json") => "application/json",
        Some("txt" | "md") => "text/plain",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

fn is_auto_blob_file_extension(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some(
            "png"
                | "jpg"
                | "jpeg"
                | "bmp"
                | "gif"
                | "webp"
                | "svg"
                | "pdf"
                | "ico"
                | "tiff"
                | "tif"
        )
    )
}

fn looks_like_mime(s: &str) -> bool {
    let base = s.split(';').next().unwrap_or(s).trim();
    let Some((ty, sub)) = base.split_once('/') else {
        return false;
    };
    if ty.is_empty() || sub.is_empty() || sub.contains('/') {
        return false;
    }
    ty.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && sub
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.'))
}

fn path_to_file_uri(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("file://") {
        return trimmed.to_owned();
    }
    let resolved =
        std::fs::canonicalize(trimmed).unwrap_or_else(|_| Path::new(trimmed).to_path_buf());
    let mut normalized = resolved.to_string_lossy().replace('\\', "/");
    if let Some(unc) = normalized.strip_prefix("//?/UNC/") {
        return format!("file://{unc}");
    }
    if let Some(stripped) = normalized.strip_prefix("//?/") {
        normalized = stripped.to_owned();
    }
    if normalized.starts_with('/') {
        format!("file://{normalized}")
    } else {
        format!("file:///{normalized}")
    }
}

fn parse_clipboard_set_tokens(tokens: &[String]) -> Option<(NamespacePath, Vec<String>, bool)> {
    let mut slice = tokens;
    if let Some(first) = slice.first()
        && first.eq_ignore_ascii_case("this")
    {
        slice = &slice[1..];
    }
    if slice.len() < 2 || !slice[0].eq_ignore_ascii_case("set") {
        return None;
    }
    if slice
        .iter()
        .any(|t| t.eq_ignore_ascii_case("then") || t.eq_ignore_ascii_case("also"))
    {
        return None;
    }
    let path = NamespacePath::parse(&slice[1]).ok()?;
    if !matches!(path.canonical.as_str(),"system.clipboard"|"system.clipboard.content") {
        return None;
    }
    let mut dry_run = false;
    let mut args = Vec::new();
    for tok in &slice[2..] {
        if tok.eq_ignore_ascii_case("--dry-run") || tok.eq_ignore_ascii_case("--dryrun") {
            dry_run = true;
        } else {
            args.push(tok.clone());
        }
    }
    Some((path, args, dry_run))
}

fn read_input_bytes(source: &str) -> io::Result<Vec<u8>> {
    if source == "-" {
        let mut buf = Vec::new();
        io::stdin().read_to_end(&mut buf)?;
        Ok(buf)
    } else {
        std::fs::read(source)
    }
}

/// Attempts smart MIME-agnostic blob input handling for `set system.clipboard`.
///
/// Returns `Some(Ok(resp))` or `Some(Err((msg, hint)))` when intercepted, or `None` to fall back
/// to normal `engine.execute_tokens(tokens)`.
fn try_execute_clipboard_set(
    engine: &S2Engine,
    tokens: &[String],
    opts: &CliOptions,
) -> Option<Result<S2Response, (String, Option<String>)>> {
    let (path, args, dry_run) = parse_clipboard_set_tokens(tokens)?;

    // Case 1: `--in <path>` or `args[0] == "-"` (stdin).
    if let Some(ref in_path) = opts.in_path {
        let bytes = match read_input_bytes(in_path) {
            Ok(b) => b,
            Err(err) => {
                return Some(Err((
                    format!("failed to read input `{in_path}`: {err}"),
                    Some("Verify the file exists and is readable, or pass `--in -` for stdin.".into()),
                )));
            }
        };
        let mime = args
            .first()
            .filter(|a| looks_like_mime(a))
            .cloned()
            .unwrap_or_else(|| infer_mime_from_path(in_path).to_owned());
        return Some(
            engine
                .execute_namespace_set_blob(&path, &[], &mime, &bytes, dry_run)
                .map_err(|e| (render::render_error(&e, opts.json, opts.compact), None)),
        );
    }

    if args.first().map(String::as_str) == Some("-") {
        let bytes = match read_input_bytes("-") {
            Ok(b) => b,
            Err(err) => {
                return Some(Err((
                    format!("failed to read stdin: {err}"),
                    Some("Pipe input via stdin, e.g. `cat img.png | s2 set clipboard - image/png`.".into()),
                )));
            }
        };
        let mime = args
            .get(1)
            .filter(|a| looks_like_mime(a))
            .cloned()
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        return Some(
            engine
                .execute_namespace_set_blob(&path, &[], &mime, &bytes, dry_run)
                .map_err(|e| (render::render_error(&e, opts.json, opts.compact), None)),
        );
    }

    // Case 2: No `--in`, and args is `[file_or_text]` or `[file_or_text, explicit_mime]`.
    if args.len() == 1 || args.len() == 2 {
        let first = &args[0];
        let explicit_mime = args.get(1).map(String::as_str);

        if explicit_mime.is_some_and(|m| m.eq_ignore_ascii_case("text/plain")) {
            return None;
        }

        if explicit_mime.is_some_and(|m| m.eq_ignore_ascii_case("text/uri-list")) {
            let uri = path_to_file_uri(first);
            return Some(
                engine
                    .execute_namespace_set_blob(&path, &[], "text/uri-list", uri.as_bytes(), dry_run)
                    .map_err(|e| (render::render_error(&e, opts.json, opts.compact), None)),
            );
        }

        let is_file = Path::new(first).is_file();
        let should_read_file = is_file
            && match explicit_mime {
                None => is_auto_blob_file_extension(first),
                Some(_) => true,
            };

        if should_read_file {
            let bytes = match std::fs::read(first) {
                Ok(b) => b,
                Err(err) => {
                    return Some(Err((
                        format!("failed to read file `{first}`: {err}"),
                        Some("Verify the file exists and is readable.".into()),
                    )));
                }
            };
            let mime = explicit_mime
                .map(str::to_owned)
                .unwrap_or_else(|| infer_mime_from_path(first).to_owned());
            return Some(
                engine
                    .execute_namespace_set_blob(&path, &[], &mime, &bytes, dry_run)
                    .map_err(|e| (render::render_error(&e, opts.json, opts.compact), None)),
            );
        }
    }

    None
}

fn try_parse_describe_proto(tokens: &[String]) -> Option<String> {
    let mut slice = tokens;
    if let Some(first) = slice.first()
        && first.eq_ignore_ascii_case("this")
    {
        slice = &slice[1..];
    }
    if slice.len() < 3
        || !(slice[0].eq_ignore_ascii_case("describe") || slice[0].eq_ignore_ascii_case("schema"))
    {
        return None;
    }

    let target = &slice[1];
    let raw_fmt: &str = if slice.len() == 4
        && (slice[2].eq_ignore_ascii_case("as")
            || slice[2].eq_ignore_ascii_case("--as")
            || slice[2].eq_ignore_ascii_case("format"))
    {
        &slice[3]
    } else if slice.len() == 3 {
        let tok = slice[2].as_str();
        let (prefix, val) = tok.split_once('=')?;
        if prefix.eq_ignore_ascii_case("as")
            || prefix.eq_ignore_ascii_case("--as")
            || prefix.eq_ignore_ascii_case("format")
        {
            val
        } else {
            return None;
        }
    } else {
        return None;
    };

    if S2OutputFormat::parse(raw_fmt).ok() != Some(S2OutputFormat::Wire(WireFormat::ProtoSchema)) {
        return None;
    }

    let entity = if let Some(domain) = CanonicalDomain::parse(target) {
        domain.name().to_owned()
    } else if let Ok(path) = NamespacePath::parse(target) {
        path.canonical
    } else {
        target.clone()
    };
    Some(entity)
}

fn wire_extension(fmt: WireFormat) -> &'static str {
    match fmt {
        WireFormat::Protobuf => "pb",
        WireFormat::Cbor => "cbor",
        WireFormat::CborSeq => "cborseq",
        WireFormat::Ndjson => "ndjson",
        WireFormat::Json => "json",
        WireFormat::ProtoSchema => "proto",
        WireFormat::Sse => "sse",
        WireFormat::MultipartMixedReplace => "mjpeg",
    }
}

fn media_output_extension(fmt: S2OutputFormat) -> &'static str {
    match fmt {
        S2OutputFormat::TextPlain => "txt",
        S2OutputFormat::TextAnsi => "ans",
        S2OutputFormat::AudioWav => "wav",
        S2OutputFormat::AudioAac => "aac",
        S2OutputFormat::AudioMp3 => "mp3",
        S2OutputFormat::VideoMp4 => "mp4",
        S2OutputFormat::ImagePng => "png",
        S2OutputFormat::ImageJpeg => "jpg",
        S2OutputFormat::Wire(w) => wire_extension(w),
    }
}

fn watch_entity_name(spec: &WatchSpec) -> &str {
    if spec.console.is_some() {
        "system.console"
    } else if spec.display.is_some() {
        "display.capture"
    } else if spec.spectrum.is_some() {
        "audio.spectrum"
    } else if let Some(ref ns) = spec.namespace {
        ns.canonical.as_str()
    } else {
        spec.domain.name()
    }
}

#[cfg(test)]
async fn execute_and_emit<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    tokens: &[String],
    opts: CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    execute_and_emit_with_tty(engine, tokens, opts, stdout, stderr, false).await
}

async fn execute_and_emit_with_tty<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    tokens: &[String],
    opts: CliOptions,
    stdout: &mut W,
    stderr: &mut E,
    stdout_is_tty: bool,
) -> ExitCode {
    if let Some(intercepted) = try_execute_clipboard_set(engine.as_ref(), tokens, &opts) {
        return match intercepted {
            Ok(resp) => emit_response(engine, resp, None, &opts, stdout, stderr, stdout_is_tty).await,
            Err((msg, Some(hint))) => {
                let formatted = render::render_cli_error(&msg, Some(&hint), opts.json, opts.compact);
                let _ = writeln!(stderr, "{formatted}");
                ExitCode::FAILURE
            }
            Err((already_rendered, None)) => {
                let _ = writeln!(stderr, "{already_rendered}");
                ExitCode::FAILURE
            }
        };
    }

    if let Some(entity) = try_parse_describe_proto(tokens) {
        return emit_proto_schema(engine.as_ref(), &entity, &opts, stdout, stderr);
    }

    #[cfg(feature = "history")]
    if let [head, tail @ ..] = tokens
        && head.eq_ignore_ascii_case("history")
    {
        let result = match tail {
            [record, domain] if record.eq_ignore_ascii_case("record") =>
                engine.record_history_domain(domain).map(|response| (response, None)),
            _ => engine.execute_history_tokens(tail),
        };
        return match result {
            Ok((response, format)) => {
                emit_response(engine, response, format, &opts, stdout, stderr, stdout_is_tty).await
            }
            Err(err) => {
                let formatted = render::render_error(&err, opts.json, opts.compact);
                let _ = writeln!(stderr, "{formatted}");
                ExitCode::FAILURE
            }
        };
    }

    let parsed = match parse_tokens(tokens) {
        Ok(cmd) => cmd,
        Err(err) => {
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    let requested_format = match &parsed {
        S2Command::Query(dq) => {
            if dq.output_format == Some(S2OutputFormat::Wire(WireFormat::ProtoSchema)) {
                return emit_proto_schema(engine.as_ref(), dq.domain.name(), &opts, stdout, stderr);
            }
            dq.output_format
        }
        S2Command::NamespaceGet {
            path,
            output_format,
            ..
        } => {
            if *output_format == Some(S2OutputFormat::Wire(WireFormat::ProtoSchema)) {
                return emit_proto_schema(engine.as_ref(), &path.canonical, &opts, stdout, stderr);
            }
            *output_format
        }
        _ => None,
    };

    let response = match engine.execute_command(parsed) {
        Ok(resp) => resp,
        Err(err) => {
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    emit_response(
        engine,
        response,
        requested_format,
        &opts,
        stdout,
        stderr,
        stdout_is_tty,
    )
    .await
}

fn contains_watch(resp: &S2Response) -> bool {
    match resp {
        S2Response::WatchRequired(_) => true,
        S2Response::Batch { results, .. } => results.iter().any(contains_watch),
        _ => false,
    }
}

fn emit_proto_schema<W: Write, E: Write>(
    engine: &S2Engine,
    entity: &str,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    let schema = match engine.proto_schema(entity) {
        Ok(s) => s,
        Err(err) => {
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    let mime = WireFormat::ProtoSchema.as_mime();
    if let Some(ref dest) = opts.out_path {
        return write_wire_file_receipt(
            dest,
            schema.as_bytes(),
            entity,
            mime,
            None,
            opts,
            stdout,
            stderr,
        );
    }

    write_raw_bytes(stdout, schema.as_bytes(), opts, stderr)
}

fn write_raw_bytes<W: Write, E: Write>(
    stdout: &mut W,
    payload: &[u8],
    opts: &CliOptions,
    stderr: &mut E,
) -> ExitCode {
    if let Err(err) = stdout.write_all(payload) {
        if err.kind() != ErrorKind::BrokenPipe {
            let formatted = render::render_cli_error(
                &format!("failed to write output to stdout: {err}"),
                None,
                opts.json,
                opts.compact,
            );
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    if let Err(err) = stdout.flush()
        && err.kind() != ErrorKind::BrokenPipe
    {
        let formatted = render::render_cli_error(
            &format!("failed to flush stdout: {err}"),
            None,
            opts.json,
            opts.compact,
        );
        let _ = writeln!(stderr, "{formatted}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments)]
fn write_wire_file_receipt<W: Write, E: Write>(
    dest: &str,
    payload: &[u8],
    entity: &str,
    mime: &str,
    rows: Option<usize>,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    if let Err(err) = std::fs::write(dest, payload) {
        let formatted = render::render_cli_error(
            &format!("failed to write output to `{dest}`: {err}"),
            Some("Verify the destination directory exists and is writable."),
            opts.json,
            opts.compact,
        );
        let _ = writeln!(stderr, "{formatted}");
        return ExitCode::FAILURE;
    }

    let receipt = if opts.json {
        let mut obj = json!({
            "kind": "wire_written",
            "entity": entity,
            "mime": mime,
            "bytes": payload.len(),
            "path": dest,
        });
        if let Some(count) = rows
            && let Some(map) = obj.as_object_mut()
        {
            map.insert("rows".into(), json!(count));
        }
        obj.to_string()
    } else {
        format!("wrote {} B ({mime}) -> {dest}", payload.len())
    };
    let _ = write_and_flush(stdout, &receipt);
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments)]
fn emit_query_wire_format<W: Write, E: Write>(
    engine: &S2Engine,
    response: &S2Response,
    domain: &str,
    rows: &[serde_json::Value],
    wire_fmt: WireFormat,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
    stdout_is_tty: bool,
) -> ExitCode {
    match wire_fmt {
        WireFormat::ProtoSchema => emit_proto_schema(engine, domain, opts, stdout, stderr),
        WireFormat::Json => {
            let rendered = render::render_json(response, opts.compact);
            if let Some(ref dest) = opts.out_path {
                let mut bytes = rendered.into_bytes();
                bytes.push(b'\n');
                return write_wire_file_receipt(
                    dest,
                    &bytes,
                    domain,
                    wire_fmt.as_mime(),
                    Some(rows.len()),
                    opts,
                    stdout,
                    stderr,
                );
            }
            let _ = write_and_flush(stdout, &rendered);
            ExitCode::SUCCESS
        }
        WireFormat::Ndjson | WireFormat::Sse => {
            let payload = match engine.encode_rows_for(domain, rows, wire_fmt) {
                Ok(bytes) => bytes,
                Err(err) => {
                    let formatted = render::render_error(&err, opts.json, opts.compact);
                    let _ = writeln!(stderr, "{formatted}");
                    return ExitCode::FAILURE;
                }
            };
            if let Some(ref dest) = opts.out_path {
                return write_wire_file_receipt(
                    dest,
                    &payload,
                    domain,
                    wire_fmt.as_mime(),
                    Some(rows.len()),
                    opts,
                    stdout,
                    stderr,
                );
            }
            write_raw_bytes(stdout, &payload, opts, stderr)
        }
        WireFormat::Cbor | WireFormat::CborSeq | WireFormat::Protobuf => {
            let payload = match engine.encode_rows_for(domain, rows, wire_fmt) {
                Ok(bytes) => bytes,
                Err(err) => {
                    let formatted = render::render_error(&err, opts.json, opts.compact);
                    let _ = writeln!(stderr, "{formatted}");
                    return ExitCode::FAILURE;
                }
            };
            let mime = wire_fmt.as_mime();
            if let Some(ref dest) = opts.out_path {
                return write_wire_file_receipt(
                    dest,
                    &payload,
                    domain,
                    mime,
                    Some(rows.len()),
                    opts,
                    stdout,
                    stderr,
                );
            }
            if opts.raw || !stdout_is_tty {
                return write_raw_bytes(stdout, &payload, opts, stderr);
            }

            let summary = if opts.json {
                json!({
                    "kind": "binary_wire_summary",
                    "entity": domain,
                    "mime": mime,
                    "rows": rows.len(),
                    "bytes": payload.len(),
                    "hint": format!(
                        "Pass --out {}.{} or --raw (or pipe stdout) to emit raw binary bytes.",
                        domain.replace('.', "_"),
                        wire_extension(wire_fmt)
                    ),
                })
                .to_string()
            } else {
                render::render_binary_wire_summary(
                    domain,
                    mime,
                    rows.len(),
                    payload.len(),
                    wire_extension(wire_fmt),
                )
            };
            let _ = write_and_flush(stdout, &summary);
            ExitCode::SUCCESS
        }
        WireFormat::MultipartMixedReplace => {
            let err = engine
                .encode_rows_for(domain, rows, wire_fmt)
                .unwrap_err();
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            ExitCode::FAILURE
        }
    }
}

async fn emit_response<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    response: S2Response,
    requested_format: Option<S2OutputFormat>,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
    stdout_is_tty: bool,
) -> ExitCode {
    match response {
        S2Response::WatchRequired(spec) => {
            stream_watch(engine, spec, opts, stdout, stderr, stdout_is_tty).await
        }
        S2Response::Batch { mode, results } if results.iter().any(contains_watch) => {
            let _ = mode;
            for step in results {
                match step {
                    S2Response::WatchRequired(spec) => {
                        let code =
                            stream_watch(engine, spec, opts, stdout, stderr, stdout_is_tty).await;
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
        S2Response::QueryResult {
            ref domain,
            ref rows,
            ..
        } if requested_format
            .and_then(S2OutputFormat::as_wire_format)
            .is_some() =>
        {
            let wire_fmt = requested_format
                .and_then(S2OutputFormat::as_wire_format)
                .expect("checked is_some");
            emit_query_wire_format(
                engine.as_ref(),
                &response,
                domain,
                rows,
                wire_fmt,
                opts,
                stdout,
                stderr,
                stdout_is_tty,
            )
        }
        S2Response::NamespaceRead(ref report)
            if (opts.out_path.is_some() || opts.raw)
                && matches!(report.value, NamespaceValue::Blob { .. }) =>
        {
            if let NamespaceValue::Blob {
                ref mime,
                ref text,
                ref raw_bytes,
                ..
            } = report.value
            {
                let payload: &[u8] = if !raw_bytes.is_empty() {
                    raw_bytes.as_slice()
                } else if let Some(t) = text.as_deref() {
                    t.as_bytes()
                } else {
                    &[]
                };

                if let Some(ref dest) = opts.out_path {
                    if let Err(err) = std::fs::write(dest, payload) {
                        let formatted = render::render_cli_error(
                            &format!("failed to write blob to `{dest}`: {err}"),
                            Some("Verify the destination directory exists and is writable."),
                            opts.json,
                            opts.compact,
                        );
                        let _ = writeln!(stderr, "{formatted}");
                        return ExitCode::FAILURE;
                    }
                    let receipt = if opts.json {
                        json!({
                            "kind": "blob_written",
                            "namespace": report.namespace,
                            "mime": mime,
                            "bytes": payload.len(),
                            "path": dest,
                        })
                        .to_string()
                    } else {
                        format!("wrote {} B ({mime}) -> {dest}", payload.len())
                    };
                    let _ = write_and_flush(stdout, &receipt);
                    return ExitCode::SUCCESS;
                }

                if opts.raw {
                    return write_raw_bytes(stdout, payload, opts, stderr);
                }
            }
            ExitCode::SUCCESS
        }
        other => {
            let rendered = if opts.json || requested_format == Some(S2OutputFormat::Wire(WireFormat::Json)) {
                render::render_json(&other, opts.compact)
            } else {
                render::render_response(&other)
            };
            let _ = write_and_flush(stdout, &rendered);
            ExitCode::SUCCESS
        }
    }
}

enum StreamSink<'a, W: Write> {
    Stdout(&'a mut W),
    File(BufWriter<std::fs::File>),
}

impl<W: Write> StreamSink<'_, W> {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Self::Stdout(w) => w.write_all(bytes),
            Self::File(f) => f.write_all(bytes),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Stdout(w) => w.flush(),
            Self::File(f) => f.flush(),
        }
    }
}

async fn stream_watch<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    spec: WatchSpec,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
    stdout_is_tty: bool,
) -> ExitCode {
    if let Some(pipeline_output) = spec.pipeline.as_ref().map(|p| p.output) {
        if pipeline_output == S2OutputFormat::Wire(WireFormat::MultipartMixedReplace) {
            return stream_watch_multipart(engine, spec, opts, stdout, stderr).await;
        }
        if pipeline_output.is_media_stream() {
            let fallback_take = spec.take;
            let fallback_within = spec.within;
            let mut pipeline = spec.pipeline.expect("checked is_some");
            if pipeline.take.is_none() {
                pipeline.take = fallback_take;
            }
            if pipeline.within.is_none() {
                pipeline.within = fallback_within;
            }
            return stream_watch_media_pipeline(
                engine,
                pipeline,
                opts,
                stdout,
                stderr,
                stdout_is_tty,
            )
            .await;
        }
    }

    if spec.console.is_some() {
        return stream_watch_console(engine, spec, opts, stdout, stderr).await;
    }

    match spec.output_format {
        Some(S2OutputFormat::Wire(WireFormat::MultipartMixedReplace)) => {
            stream_watch_multipart(engine, spec, opts, stdout, stderr).await
        }
        Some(S2OutputFormat::Wire(WireFormat::CborSeq | WireFormat::Cbor)) => {
            stream_watch_binary(engine, spec, WireFormat::CborSeq, opts, stdout, stderr).await
        }
        Some(S2OutputFormat::Wire(WireFormat::Protobuf)) => {
            stream_watch_binary(engine, spec, WireFormat::Protobuf, opts, stdout, stderr).await
        }
        Some(S2OutputFormat::Wire(WireFormat::ProtoSchema)) => {
            emit_proto_schema(engine.as_ref(), watch_entity_name(&spec), opts, stdout, stderr)
        }
        None
        | Some(S2OutputFormat::Wire(WireFormat::Sse | WireFormat::Ndjson | WireFormat::Json))
        | Some(
            S2OutputFormat::TextPlain
                | S2OutputFormat::TextAnsi
                | S2OutputFormat::ImagePng
                | S2OutputFormat::ImageJpeg
                | S2OutputFormat::AudioWav
                | S2OutputFormat::AudioAac
                | S2OutputFormat::AudioMp3
                | S2OutputFormat::VideoMp4,
        ) => {
            stream_watch_ndjson(engine, spec, opts, stdout, stderr).await
        }
    }
}

async fn wait_ctrl_c() {
    if tokio::signal::ctrl_c().await.is_err() {
        std::future::pending::<()>().await;
    }
}

fn patch_wav_file_header(dest: &str) -> io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dest)?;
    let total_len = file.metadata()?.len();
    if total_len < 44 {
        return Ok(());
    }
    if total_len <= 64 * 1024 * 1024 {
        let mut buf = Vec::with_capacity(total_len as usize);
        file.read_to_end(&mut buf)?;
        s2_engine::fmp4::patch_wav_header_sizes(&mut buf);
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&buf[..44])?;
    } else {
        let riff_size = u32::try_from(total_len - 8).unwrap_or(u32::MAX);
        let data_size = u32::try_from(total_len - 44).unwrap_or(u32::MAX);
        file.seek(SeekFrom::Start(4))?;
        file.write_all(&riff_size.to_le_bytes())?;
        file.seek(SeekFrom::Start(40))?;
        file.write_all(&data_size.to_le_bytes())?;
    }
    file.flush()?;
    Ok(())
}

async fn stream_watch_media_pipeline<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    pipeline: PipelineSpec,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
    stdout_is_tty: bool,
) -> ExitCode {
    let output = pipeline.output;
    let mime = output.as_mime();

    // TTY binary safety guard: refuse cleanly BEFORE starting encoders or spewing raw bytes.
    if opts.out_path.is_none() && !opts.raw && stdout_is_tty {
        let ext = media_output_extension(output);
        let example = match output {
            S2OutputFormat::AudioWav => "s2 watch audio as wav --out clip.wav",
            S2OutputFormat::AudioAac => "s2 watch audio as aac --out clip.aac",
            S2OutputFormat::AudioMp3 => "s2 watch audio as mp3 --out clip.mp3",
            S2OutputFormat::VideoMp4 => "s2 watch screen.capture as mp4 --out clip.mp4",
            _ => "s2 watch audio as wav --out clip.wav",
        };
        let msg = format!(
            "binary media stream ({mime}) requires --out <file> or --raw (or pipe stdout)"
        );
        let hint = format!(
            "Record to a file with `--out clip.{ext}` (e.g. `{example}`) or pass `--raw` / pipe stdout."
        );
        let formatted = render::render_cli_error(&msg, Some(&hint), opts.json, opts.compact);
        let _ = writeln!(stderr, "{formatted}");
        return ExitCode::FAILURE;
    }

    let take = pipeline.take;
    let within = pipeline.within;

    let mut sub = match engine.subscribe_media_pipeline(pipeline) {
        Ok(sub) => sub,
        Err(err) => {
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    let sub_mime = sub.mime;
    let encoder = sub.encoder.clone();

    let mut file_sink: Option<BufWriter<std::fs::File>> = None;
    if let Some(ref dest) = opts.out_path {
        match std::fs::File::create(dest) {
            Ok(f) => file_sink = Some(BufWriter::new(f)),
            Err(err) => {
                let formatted = render::render_cli_error(
                    &format!("failed to create output file `{dest}`: {err}"),
                    Some("Verify the destination directory exists and is writable."),
                    opts.json,
                    opts.compact,
                );
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
        }
    }

    let mut chunks: usize = 0;
    let mut total_bytes: usize = 0;
    let mut broken_pipe = false;

    {
        let mut sink = match file_sink.take() {
            Some(f) => StreamSink::File(f),
            None => StreamSink::Stdout(stdout),
        };

        if !sub.init_segment.is_empty() {
            let write_res = sink
                .write_all(&sub.init_segment)
                .and_then(|()| sink.flush());
            if let Err(err) = write_res {
                if err.kind() == ErrorKind::BrokenPipe {
                    return ExitCode::SUCCESS;
                }
                let formatted = render::render_cli_error(
                    &format!("failed to write media stream header: {err}"),
                    None,
                    opts.json,
                    opts.compact,
                );
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
            total_bytes += sub.init_segment.len();
        }

        let deadline = within.map(|d| tokio::time::Instant::now() + d);
        let ctrl_c = wait_ctrl_c();
        tokio::pin!(ctrl_c);
        let deadline_sleep = async {
            match deadline {
                Some(dl) => tokio::time::sleep_until(dl).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::pin!(deadline_sleep);

        while take.is_none_or(|max| chunks < max) {
            let recv_res = tokio::select! {
                biased;
                _ = &mut ctrl_c => break,
                _ = &mut deadline_sleep => break,
                res = sub.rx.recv() => res,
            };

            match recv_res {
                Ok(item) => match item.as_ref() {
                    Ok(chunk) => {
                        if !chunk.bytes.is_empty() {
                            let write_res =
                                sink.write_all(&chunk.bytes).and_then(|()| sink.flush());
                            if let Err(err) = write_res {
                                if err.kind() == ErrorKind::BrokenPipe {
                                    broken_pipe = true;
                                    break;
                                }
                                let formatted = render::render_cli_error(
                                    &format!("failed to write media stream chunk: {err}"),
                                    None,
                                    opts.json,
                                    opts.compact,
                                );
                                let _ = writeln!(stderr, "{formatted}");
                                return ExitCode::FAILURE;
                            }
                            total_bytes += chunk.bytes.len();
                            chunks += 1;
                        }
                    }
                    Err(err) => {
                        let formatted = render::render_error(err, opts.json, opts.compact);
                        let _ = writeln!(stderr, "{formatted}");
                        return ExitCode::FAILURE;
                    }
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }

        if !broken_pipe
            && let Err(err) = sink.flush()
        {
            if err.kind() == ErrorKind::BrokenPipe {
                broken_pipe = true;
            } else {
                let formatted = render::render_cli_error(
                    &format!("failed to flush media stream output: {err}"),
                    None,
                    opts.json,
                    opts.compact,
                );
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
        }
    }

    // Release subscription immediately so background encoders stop cleanly.
    drop(sub);

    if let Some(ref dest) = opts.out_path {
        if output == S2OutputFormat::AudioWav
            && let Err(err) = patch_wav_file_header(dest)
        {
            let formatted = render::render_cli_error(
                &format!("failed to patch WAV header sizes in `{dest}`: {err}"),
                None,
                opts.json,
                opts.compact,
            );
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }

        let receipt = if opts.json {
            json!({
                "kind": "media_stream_written",
                "mime": sub_mime,
                "encoder": encoder,
                "chunks": chunks,
                "bytes": total_bytes,
                "path": dest,
            })
            .to_string()
        } else {
            format!("wrote {total_bytes} B ({chunks} chunks, {sub_mime}, {encoder}) -> {dest}")
        };
        let _ = write_and_flush(stdout, &receipt);
    }

    let _ = broken_pipe;
    ExitCode::SUCCESS
}

async fn stream_watch_multipart<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    spec: WatchSpec,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    let mut stream = engine.subscribe_display_raw(spec);
    let mut file_sink: Option<BufWriter<std::fs::File>> = None;
    if let Some(ref dest) = opts.out_path {
        match std::fs::File::create(dest) {
            Ok(f) => file_sink = Some(BufWriter::new(f)),
            Err(err) => {
                let formatted = render::render_cli_error(
                    &format!("failed to create output file `{dest}`: {err}"),
                    Some("Verify the destination directory exists and is writable."),
                    opts.json,
                    opts.compact,
                );
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
        }
    }

    let mut frames: usize = 0;
    let mut total_bytes: usize = 0;
    {
        let mut sink = match file_sink.take() {
            Some(f) => StreamSink::File(f),
            None => StreamSink::Stdout(stdout),
        };

        while let Some(item) = stream.next().await {
            match item {
                Ok(packet) => {
                    let header = format!(
                        "--s2-frame\r\n\
                         Content-Type: {}\r\n\
                         Content-Length: {}\r\n\
                         X-S2-Encoder: {}\r\n\
                         X-S2-Motion: {:.4}\r\n\
                         X-S2-Dominant-Color: {}\r\n\
                         \r\n",
                        packet.frame.mime,
                        packet.raw_bytes.len(),
                        packet.frame.encoder,
                        packet.frame.motion,
                        packet.frame.dominant_color,
                    );
                    let write_res = sink
                        .write_all(header.as_bytes())
                        .and_then(|()| sink.write_all(&packet.raw_bytes))
                        .and_then(|()| sink.write_all(b"\r\n"))
                        .and_then(|()| sink.flush());
                    if let Err(err) = write_res {
                        if err.kind() == ErrorKind::BrokenPipe {
                            return ExitCode::SUCCESS;
                        }
                        let formatted = render::render_cli_error(
                            &format!("failed to write multipart frame: {err}"),
                            None,
                            opts.json,
                            opts.compact,
                        );
                        let _ = writeln!(stderr, "{formatted}");
                        return ExitCode::FAILURE;
                    }
                    frames += 1;
                    total_bytes += header.len() + packet.raw_bytes.len() + 2;
                }
                Err(err) => {
                    let formatted = render::render_error(&err, opts.json, opts.compact);
                    let _ = writeln!(stderr, "{formatted}");
                    return ExitCode::FAILURE;
                }
            }
        }
    }

    if let Some(ref dest) = opts.out_path {
        let mime = WireFormat::MultipartMixedReplace.as_mime();
        let receipt = if opts.json {
            json!({
                "kind": "stream_written",
                "mime": mime,
                "frames": frames,
                "bytes": total_bytes,
                "path": dest,
            })
            .to_string()
        } else {
            format!("wrote {total_bytes} B ({frames} frames, {mime}) -> {dest}")
        };
        let _ = write_and_flush(stdout, &receipt);
    }

    ExitCode::SUCCESS
}

async fn stream_watch_binary<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    spec: WatchSpec,
    wire_fmt: WireFormat,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    let entity = watch_entity_name(&spec).to_owned();
    let mut stream = engine.watch(spec);
    let mut file_sink: Option<BufWriter<std::fs::File>> = None;
    if let Some(ref dest) = opts.out_path {
        match std::fs::File::create(dest) {
            Ok(f) => file_sink = Some(BufWriter::new(f)),
            Err(err) => {
                let formatted = render::render_cli_error(
                    &format!("failed to create output file `{dest}`: {err}"),
                    Some("Verify the destination directory exists and is writable."),
                    opts.json,
                    opts.compact,
                );
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
        }
    }

    let mut frames: usize = 0;
    let mut total_bytes: usize = 0;
    {
        let mut sink = match file_sink.take() {
            Some(f) => StreamSink::File(f),
            None => StreamSink::Stdout(stdout),
        };

        while let Some(item) = stream.next().await {
            match item {
                Ok(event) => {
                    let encoded = match wire_fmt {
                        WireFormat::Protobuf => {
                            let batch = match engine.encode_rows_for(
                                &entity,
                                std::slice::from_ref(&event.row),
                                WireFormat::Protobuf,
                            ) {
                                Ok(bytes) => bytes,
                                Err(err) => {
                                    let formatted =
                                        render::render_error(&err, opts.json, opts.compact);
                                    let _ = writeln!(stderr, "{formatted}");
                                    return ExitCode::FAILURE;
                                }
                            };
                            // `encode_rows_for(..., Protobuf)` writes `0x0A <varint(len)> <msg>`.
                            // Stripping the single-row batch tag `0x0A` yields a standard
                            // varint length-delimited Protobuf streaming frame.
                            if batch.first() == Some(&0x0A) {
                                batch[1..].to_vec()
                            } else {
                                batch
                            }
                        }
                        _ => {
                            let ev_val = match serde_json::to_value(&event) {
                                Ok(v) => v,
                                Err(err) => {
                                    let formatted = render::render_cli_error(
                                        &format!("failed to serialize stream event: {err}"),
                                        None,
                                        opts.json,
                                        opts.compact,
                                    );
                                    let _ = writeln!(stderr, "{formatted}");
                                    return ExitCode::FAILURE;
                                }
                            };
                            match engine.encode_rows_for(
                                &entity,
                                std::slice::from_ref(&ev_val),
                                WireFormat::CborSeq,
                            ) {
                                Ok(bytes) => bytes,
                                Err(err) => {
                                    let formatted =
                                        render::render_error(&err, opts.json, opts.compact);
                                    let _ = writeln!(stderr, "{formatted}");
                                    return ExitCode::FAILURE;
                                }
                            }
                        }
                    };

                    let write_res = sink.write_all(&encoded).and_then(|()| sink.flush());
                    if let Err(err) = write_res {
                        if err.kind() == ErrorKind::BrokenPipe {
                            return ExitCode::SUCCESS;
                        }
                        let formatted = render::render_cli_error(
                            &format!("failed to write binary stream frame: {err}"),
                            None,
                            opts.json,
                            opts.compact,
                        );
                        let _ = writeln!(stderr, "{formatted}");
                        return ExitCode::FAILURE;
                    }
                    frames += 1;
                    total_bytes += encoded.len();
                }
                Err(err) => {
                    let formatted = render::render_error(&err, opts.json, opts.compact);
                    let _ = writeln!(stderr, "{formatted}");
                    return ExitCode::FAILURE;
                }
            }
        }
    }

    if let Some(ref dest) = opts.out_path {
        let mime = wire_fmt.as_mime();
        let receipt = if opts.json {
            json!({
                "kind": "stream_written",
                "entity": entity,
                "mime": mime,
                "frames": frames,
                "bytes": total_bytes,
                "path": dest,
            })
            .to_string()
        } else {
            format!("wrote {total_bytes} B ({frames} frames, {mime}) -> {dest}")
        };
        let _ = write_and_flush(stdout, &receipt);
    }

    ExitCode::SUCCESS
}

async fn stream_watch_console<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    spec: WatchSpec,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    let as_ndjson = opts.json
        || matches!(
            spec.output_format,
            Some(S2OutputFormat::Wire(WireFormat::Ndjson | WireFormat::Json))
        );
    let mut stream = engine.watch_console(spec);
    while let Some(item) = stream.next().await {
        match item {
            Ok(diff) => {
                let out = if as_ndjson {
                    render::render_console_diff_ndjson(&diff)
                } else {
                    render::render_console_diff_human(&diff)
                };
                if !write_and_flush(stdout, &out) {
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

async fn stream_watch_ndjson<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    spec: WatchSpec,
    opts: &CliOptions,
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
    fn protected_serve_has_no_tcp_fallback() {
        let base = ["serve-protected", "/run/s2/verified.sock", "s2.protected.node.test", "0"];
        let (_, action) = parse_cli_args(&args(&base)).unwrap();
        assert!(matches!(action, CliAction::ServeProtected { koi_uid: 0, .. }));
        for bad in ["--bind", "--port", "--no-koi", "--no-mdns", "extra"] {
            let mut params = args(&base);
            params.push(bad.into());
            assert!(parse_cli_args(&params).is_err());
        }
        assert!(parse_cli_args(&args(&base[..3])).is_err());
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
                compact: true,
                out_path: None,
                in_path: None,
                raw: false,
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
    fn parses_serve_defaults_bind_port_read_only_no_mdns_and_no_koi() {
        let (_, act_default) = parse_cli_args(&args(&["serve"])).unwrap();
        assert_eq!(
            act_default,
            CliAction::Serve {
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
                addr: "0.0.0.0:9001".parse().unwrap(),
                read_only: true,
                locked: false,
                posture: None,
                no_mdns: true,
                no_koi: true,
            }
        );

        let (_, act_ro_short) =
            parse_cli_args(&args(&["serve", "--ro", "-p", "7733"])).unwrap();
        assert_eq!(
            act_ro_short,
            CliAction::Serve {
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
                addr: "127.0.0.1:7722".parse().unwrap(),
                read_only: false,
                locked: true,
                posture: None,
                no_mdns: false,
                no_koi: false,
            }
        );

        let (_, act_posture) =
            parse_cli_args(&args(&["serve", "--posture", "mesh_ops"])).unwrap();
        assert_eq!(
            act_posture,
            CliAction::Serve {
                addr: "127.0.0.1:7722".parse().unwrap(),
                read_only: false,
                locked: false,
                posture: Some(PolicyPosture::TrustedMeshOps),
                no_mdns: false,
                no_koi: false,
            }
        );

        let (_, act_posture_eq) =
            parse_cli_args(&args(&["serve", "--posture=local_only"])).unwrap();
        assert_eq!(
            act_posture_eq,
            CliAction::Serve {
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

        let override_pol = build_policy_with_posture_override(Some(PolicyPosture::TrustedMeshOps));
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

        let (_, act_ro) = parse_cli_args(&args(&["mcp", "--read-only", "--posture=local_only"])).unwrap();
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
            &args(&["this", "services", "where", "status=up", "count"]),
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
        assert_eq!(lines.len(), 2, "expected step 1 receipt + 1 watch event: {stdout_str}");
        let step1: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(step1["kind"], "scalar_count");
        let step2_ev: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(step2_ev["domain"], "services");
        assert_eq!(step2_ev["event"], "snapshot");
    }

    #[test]
    fn parses_blob_io_flags_anywhere_in_argv() {
        let (opts, action) = parse_cli_args(&args(&[
            "get",
            "clipboard",
            "--out",
            "clip.png",
            "image/png",
            "--raw",
        ]))
        .unwrap();
        assert_eq!(opts.out_path.as_deref(), Some("clip.png"));
        assert!(opts.raw);
        assert_eq!(opts.in_path, None);
        assert_eq!(
            action,
            CliAction::Execute {
                tokens: args(&["get", "clipboard", "image/png"])
            }
        );

        let (opts_eq, action_eq) = parse_cli_args(&args(&[
            "--in=shot.png",
            "set",
            "clipboard",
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
                tokens: args(&["set", "clipboard"])
            }
        );

        assert!(parse_cli_args(&args(&["get", "clipboard", "--out"])).is_err());
        assert!(parse_cli_args(&args(&["get", "clipboard", "--out="])).is_err());
        assert!(parse_cli_args(&args(&["set", "clipboard", "--in"])).is_err());
        assert!(parse_cli_args(&args(&["set", "clipboard", "--in="])).is_err());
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
        assert_eq!(infer_mime_from_path("unknown.xyz"), "application/octet-stream");
        assert_eq!(infer_mime_from_path("-"), "application/octet-stream");
    }

    #[tokio::test]
    async fn execute_and_emit_handles_clipboard_out_raw_and_smart_set_blob() {
        let engine = fixture_engine();
        let tmp_dir = std::env::temp_dir().join(format!("s2_cli_blob_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);

        // 1. `s2 get clipboard --out <temp_file>` writes default fixture bytes cleanly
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

        // 2. `s2 get clipboard image/png --out <temp_png> --json` writes PNG bytes & JSON receipt
        let out_png = tmp_dir.join("clip_out.png");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["get", "clipboard", "image/png"]),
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
        assert_eq!(png_bytes, vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        let receipt_json: Value =
            serde_json::from_str(std::str::from_utf8(&out).unwrap().trim()).unwrap();
        assert_eq!(receipt_json["kind"], "blob_written");
        assert_eq!(receipt_json["mime"], "image/png");
        assert_eq!(receipt_json["bytes"], 8);

        // 3. `s2 get clipboard image/png --raw` streams raw bytes without trailing newline
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["get", "clipboard", "image/png"]),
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

        // 4. `s2 set clipboard <temp_jpg> --dry-run` infers image/jpeg and returns planned_dry_run
        let temp_jpg = tmp_dir.join("sample.jpg");
        std::fs::write(&temp_jpg, [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]).unwrap();
        let temp_jpg_str = temp_jpg.to_string_lossy().into_owned();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["set", "clipboard", &temp_jpg_str, "--dry-run"]),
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
        let set_json: Value =
            serde_json::from_str(std::str::from_utf8(&out).unwrap().trim()).unwrap();
        assert_eq!(set_json["kind"], "namespace_receipt");
        assert_eq!(set_json["namespace"], "system.clipboard");
        assert_eq!(set_json["outcome"], "planned_dry_run");
        assert_eq!(set_json["current"]["mime"], "image/jpeg");
        assert_eq!(set_json["current"]["bytes"], 6);

        // 5. `s2 set clipboard <temp_jpg> text/uri-list --dry-run` canonicalizes into file:/// URI
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["set", "clipboard", &temp_jpg_str, "text/uri-list", "--dry-run"]),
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
        let uri_json: Value =
            serde_json::from_str(std::str::from_utf8(&out).unwrap().trim()).unwrap();
        assert_eq!(uri_json["outcome"], "planned_dry_run");
        assert_eq!(uri_json["current"]["mime"], "text/uri-list");
        assert!(
            uri_json["current"]["preview"]
                .as_str()
                .unwrap_or("")
                .starts_with("file:///")
        );

        // 6. `s2 set clipboard --in <temp_jpg> --dry-run` reads bytes & infers image/jpeg
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["set", "clipboard", "--dry-run"]),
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
        let in_json: Value =
            serde_json::from_str(std::str::from_utf8(&out).unwrap().trim()).unwrap();
        assert_eq!(in_json["outcome"], "planned_dry_run");
        assert_eq!(in_json["current"]["mime"], "image/jpeg");
        assert_eq!(in_json["current"]["bytes"], 6);

        // 7. `s2 get audio.devices.playback select id,name` renders clean table
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["get", "audio.devices.playback", "select", "id,name"]),
            CliOptions::default(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(err.is_empty());
        let table = String::from_utf8(out).unwrap();
        assert!(table.contains("SYSTEM.AUDIO.DEVICES.PLAYBACK"));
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
                    let s = bytes.get(*pos..*pos + 2).ok_or_else(|| "EOF u16".to_owned())?;
                    *pos += 2;
                    Ok(u64::from(u16::from_be_bytes([s[0], s[1]])))
                }
                26 => {
                    let s = bytes.get(*pos..*pos + 4).ok_or_else(|| "EOF u32".to_owned())?;
                    *pos += 4;
                    Ok(u64::from(u32::from_be_bytes([s[0], s[1], s[2], s[3]])))
                }
                27 => {
                    let s = bytes.get(*pos..*pos + 8).ok_or_else(|| "EOF u64".to_owned())?;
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
                let s = bytes.get(*pos..*pos + len).ok_or_else(|| "EOF bytes".to_owned())?;
                *pos += len;
                Ok(json!(s))
            }
            3 => {
                let len = read_arg(bytes, pos, ai)? as usize;
                let s = bytes.get(*pos..*pos + len).ok_or_else(|| "EOF text".to_owned())?;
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
                    let s = bytes.get(*pos..*pos + 4).ok_or_else(|| "EOF f32".to_owned())?;
                    *pos += 4;
                    Ok(json!(f32::from_be_bytes([s[0], s[1], s[2], s[3]])))
                }
                27 => {
                    let s = bytes.get(*pos..*pos + 8).ok_or_else(|| "EOF f64".to_owned())?;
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
                return Err(format!("expected repeated field 1 tag 0x0A, got 0x{tag:02X}"));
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
        let tmp_dir =
            std::env::temp_dir().join(format!("s2_cli_wire_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);

        let expected_proc_rows = engine.adapter().processes().unwrap().len().min(2);
        assert!(expected_proc_rows >= 1);

        // 1. `s2 processes take 2 as cbor --raw` decodes valid RFC 8949 CBOR array of process maps
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["processes", "take", "2", "as", "cbor"]),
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

        // 2. `s2 services take 2 as cbor-seq --raw` decodes 2 sequential CBOR maps
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["services", "take", "2", "as", "cbor-seq"]),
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

        // 3. `s2 processes take 2 as protobuf --raw` produces valid non-empty Protobuf v3 batch
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["processes", "take", "2", "as", "protobuf"]),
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

        // 4. `s2 processes take 2 as protobuf --out <file>` writes raw bytes & prints crisp receipt
        let out_pb = tmp_dir.join("procs.pb");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["processes", "take", "2", "as", "protobuf"]),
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
            receipt.contains(&format!("wrote {} B (application/x-protobuf) -> ", pb_bytes.len())),
            "unexpected receipt: {receipt}"
        );

        // 5. Interactive TTY guard suppresses raw binary garbage and shows MIME, bytes, and `next:`
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit_with_tty(
            &engine,
            &args(&["processes", "take", "2", "as", "protobuf"]),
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

        // 6. `s2 services take 2 as ndjson` emits 2 clean JSON lines
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["services", "take", "2", "as", "ndjson"]),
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

        // 7. `s2 processes as proto` and `s2 describe processes as proto` emit proto3 schema
        for cmd_tokens in [
            args(&["processes", "as", "proto"]),
            args(&["describe", "processes", "as", "proto"]),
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
            assert!(proto.contains("message ProcessRecordBatch"), "proto:\n{proto}");
        }

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn execute_and_emit_display_compression_jpeg_and_encoder_receipt() {
        let engine = fixture_engine();
        let tmp_dir =
            std::env::temp_dir().join(format!("s2_cli_display_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);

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

        // 3. Human-readable receipt without `--out` displays encoder cleanly (`screen.capture/mon-2`)
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["get", "screen.capture/mon-2", "width=160"]),
            CliOptions::default(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(err.is_empty());
        let human = String::from_utf8(out).unwrap();
        assert!(human.contains("encoder : rust/deflate-png"), "human:\n{human}");
        assert!(human.contains("--out capture-mon-2.png"), "human:\n{human}");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn execute_and_emit_streams_multipart_cbor_seq_and_protobuf_watches() {
        let engine = fixture_engine();

        // 1. `s2 watch screen.capture width=160 compression=auto take 2 every 10ms as multipart/x-mixed-replace`
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&[
                "watch",
                "screen.capture",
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

        // 2. `s2 watch services take 2 every 10ms as cbor-seq` streams valid RFC 8742 CBOR items
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&[
                "watch",
                "services",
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
            assert_eq!(item["domain"], "services");
            cbor_frames += 1;
        }
        assert_eq!(cbor_frames, 2);

        // 3. `s2 watch services take 2 every 10ms as protobuf` streams length-delimited Protobuf frames
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&[
                "watch",
                "services",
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
        let tmp_dir =
            std::env::temp_dir().join(format!("s2_cli_wav_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let out_wav = tmp_dir.join("clip.wav");
        let out_wav_str = out_wav.to_string_lossy().into_owned();

        let (opts, action) = parse_cli_args(&args(&[
            "watch",
            "audio",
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
        assert!(err.is_empty(), "unexpected stderr: {}", String::from_utf8_lossy(&err));

        let bytes = std::fs::read(&out_wav).expect("temp WAV file exists");
        assert!(bytes.len() > 44, "expected WAV header + PCM payload, got {} B", bytes.len());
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
            &args(&["watch", "audio", "as", "wav"]),
            CliOptions::default(),
            &mut out,
            &mut err,
            true,
        )
        .await;
        assert_eq!(code, ExitCode::FAILURE);
        assert!(out.is_empty(), "must not emit raw binary bytes to interactive TTY stdout");
        let err_str = String::from_utf8(err).expect("UTF-8 error guidance");
        assert!(
            err_str.contains(
                "binary media stream (audio/wav) requires --out <file> or --raw (or pipe stdout)"
            ),
            "unexpected TTY error:\n{err_str}"
        );
        assert!(
            err_str.contains("s2 watch audio as wav --out clip.wav"),
            "expected ready-to-run example:\n{err_str}"
        );

        // Structured JSON interactive TTY refusal for video/mp4
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit_with_tty(
            &engine,
            &args(&["watch", "screen.capture", "as", "mp4"]),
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
        assert!(out.is_empty(), "must not emit raw MP4 bytes to interactive TTY stdout");
        let err_json: Value =
            serde_json::from_str(std::str::from_utf8(&err).unwrap().trim()).expect("valid JSON");
        assert_eq!(err_json["kind"], "cli");
        assert!(
            err_json["error"]
                .as_str()
                .unwrap_or("")
                .contains("binary media stream (video/mp4) requires --out <file> or --raw (or pipe stdout)")
        );
    }

    #[tokio::test]
    async fn cli_watch_reactive_ppm_file_as_multipart() {
        let engine = fixture_engine();
        let tmp_dir =
            std::env::temp_dir().join(format!("s2_cli_ppm_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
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
        assert!(err.is_empty(), "unexpected stderr: {}", String::from_utf8_lossy(&err));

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
        assert_eq!(code, ExitCode::SUCCESS, "stderr: {}", String::from_utf8_lossy(&err));
        let rendered = String::from_utf8(out).unwrap();
        assert!(
            rendered.contains("CONSOLE: tty1 (80x25, cursor=17,4, unicode, color)"),
            "expected bordered console header, got:\n{rendered}"
        );
        assert!(rendered.contains("node-zero login:"));

        // 2. `s2 console as image/png --raw` emits valid PNG bytes
        let (opts, action) = parse_cli_args(&args(&["console.screen", "as", "image/png", "--raw"])).unwrap();
        let CliAction::Execute { tokens } = action else {
            panic!("expected Execute action");
        };
        let mut png_out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(&engine, &tokens, opts, &mut png_out, &mut err).await;
        assert_eq!(code, ExitCode::SUCCESS, "stderr: {}", String::from_utf8_lossy(&err));
        assert!(
            png_out.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            "expected valid PNG magic header"
        );

        // 3. `s2 watch console --json every 100ms within 250ms` emits NDJSON ConsoleDiffEvent
        let (opts, action) = parse_cli_args(&args(&[
            "--json",
            "watch",
            "console",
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
        assert_eq!(code, ExitCode::SUCCESS, "stderr: {}", String::from_utf8_lossy(&err));
        let text = String::from_utf8(watch_out).unwrap();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines.len(), 1, "expected 1 initial full diff line, got:\n{text}");
        let ev: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(ev["id"], "tty1");
        assert_eq!(ev["full"], true);
        assert_eq!(ev["seq"], 1);
    }

    #[tokio::test]
    async fn cli_slice2_fleet_packages_and_update_commands_format_cleanly() {
        use s2_engine::FixtureFleetProvider;

        let engine = Arc::new(S2Engine::with_fleet(
            Arc::new(FixtureAdapter),
            Arc::new(FixtureFleetProvider),
        ));

        // 1. `s2 fleet` -> lists discovered fleet cards cleanly
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["fleet"]),
            CliOptions::default(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, ExitCode::SUCCESS, "stderr: {}", String::from_utf8_lossy(&err));
        let fleet_txt = String::from_utf8(out).unwrap();
        assert!(!fleet_txt.trim().is_empty(), "expected non-empty `s2 fleet` output");

        // 2. `s2 fleet/all packages.updates` -> executes across fleet peers and formats cleanly
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["fleet/all", "packages.updates"]),
            CliOptions::default(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, ExitCode::SUCCESS, "stderr: {}", String::from_utf8_lossy(&err));
        let fleet_pkgs = String::from_utf8(out).unwrap();
        assert!(
            fleet_pkgs.contains("FLEET RESULT:"),
            "expected FLEET RESULT header, got:\n{fleet_pkgs}"
        );

        // 3. `s2 fleet/all run update.run --dry-run` -> executes fleet fan-out & formats cleanly
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["fleet/all", "run", "update.run", "--dry-run"]),
            CliOptions::default(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, ExitCode::SUCCESS, "stderr: {}", String::from_utf8_lossy(&err));
        let fleet_upd = String::from_utf8(out).unwrap();
        assert!(
            fleet_upd.contains("FLEET RESULT:"),
            "expected FLEET RESULT header, got:\n{fleet_upd}"
        );

        // 3b. Local `s2 run update.run --dry-run` -> formats DRY-RUN receipt cleanly
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["run", "update.run", "--dry-run"]),
            CliOptions::default(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, ExitCode::SUCCESS, "stderr: {}", String::from_utf8_lossy(&err));
        let local_upd = String::from_utf8(out).unwrap();
        assert!(
            local_upd.contains("system.update.run") && local_upd.contains("DRY-RUN"),
            "expected system.update.run DRY-RUN receipt, got:\n{local_upd}"
        );

        // 4. `s2 packages` -> lists packages cleanly
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_and_emit(
            &engine,
            &args(&["packages"]),
            CliOptions::default(),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, ExitCode::SUCCESS, "stderr: {}", String::from_utf8_lossy(&err));
        let pkgs_txt = String::from_utf8(out).unwrap();
        assert!(
            pkgs_txt.contains("system.packages") || pkgs_txt.contains("NAME"),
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
        assert_eq!(code, ExitCode::SUCCESS, "stderr: {}", String::from_utf8_lossy(&err));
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
        assert_eq!(code, ExitCode::SUCCESS, "stderr: {}", String::from_utf8_lossy(&err));
        assert!(err.is_empty(), "unexpected stderr: {}", String::from_utf8_lossy(&err));
        let watch_txt = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = watch_txt.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines.len(), 1, "expected 1 snapshot line, got:\n{watch_txt}");
        let ev: Value = serde_json::from_str(lines[0]).expect("valid NDJSON event");
        assert_eq!(ev["domain"], "system.update");
        assert_eq!(ev["event"], "snapshot");
    }
}
