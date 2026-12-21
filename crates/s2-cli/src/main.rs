#![forbid(unsafe_code)]

mod mcp;
mod render;

use futures_util::StreamExt;
use s2_engine::{PlatformAdapter, S2Engine, S2Response, WatchSpec, assemble_machine_card};
use s2_fleet::http_client;
use s2_fleet::{KoiRegistrar, MdnsAdvertiser, MdnsFleetProvider};
use s2_spec::{CapabilityPolicy, CardMode, KoiSpaceSummary, NamespacePath, NamespaceValue};
use s2_web::ServeOptions;
use serde_json::json;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

fn native_engine_with_koi(enable_koi: bool) -> S2Engine {
    let fleet = if enable_koi {
        MdnsFleetProvider::new()
    } else {
        MdnsFleetProvider::new().with_koi_url(None)
    };
    let policy = CapabilityPolicy::load_or_default();
    S2Engine::with_fleet_and_policy(native_adapter(), Arc::new(fleet), policy)
}

fn native_engine() -> S2Engine {
    native_engine_with_koi(true)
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
        no_mdns: bool,
        no_koi: bool,
    },
    ServeHelp,
    Launch {
        addr: SocketAddr,
        read_only: bool,
        no_mdns: bool,
        no_koi: bool,
        foreground: bool,
        no_open: bool,
    },
    LaunchHelp,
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
                "Usage: s2 serve [--bind <host:port>] [--port <port>] [--read-only] [--no-mdns] [--no-koi]\n\n\
                 Options:\n  \
                   --bind <addr>      Socket address to bind (default: 127.0.0.1:{DEFAULT_SERVE_PORT})\n  \
                   --port, -p <port>  TCP port to listen on (overrides bind port; default: {DEFAULT_SERVE_PORT})\n  \
                   --read-only, --ro  Block live mutations (allow --dry-run) and advertise mode=ro via mDNS\n  \
                   --no-mdns          Disable LAN mDNS (_s2._tcp.local.) MachineCard advertising\n  \
                   --no-koi           Disable opportunistic Koi route/offer/readiness integration"
            );
            ExitCode::SUCCESS
        }
        CliAction::Serve {
            addr,
            read_only,
            no_mdns,
            no_koi,
        } => {
            run_serve(addr, read_only, no_mdns, no_koi, opts).await
        }
        CliAction::LaunchHelp => {
            let _ = writeln!(
                io::stdout(),
                "Usage: s2 launch [--bind <host:port>] [--port <port>] [--read-only] [--no-mdns] [--no-koi] [--foreground] [--no-open]\n\n\
                 Starts the S² web console (or reuses an already-running instance on the target port)\n\
                 and opens it in your default browser.\n\n\
                 Options:\n  \
                   --bind <addr>       Socket address to bind (default: 127.0.0.1:{DEFAULT_SERVE_PORT})\n  \
                   --port, -p <port>   TCP port to listen on (overrides bind port; default: {DEFAULT_SERVE_PORT})\n  \
                   --read-only, --ro   Block live mutations (allow --dry-run) and advertise mode=ro via mDNS\n  \
                   --no-mdns           Disable LAN mDNS (_s2._tcp.local.) MachineCard advertising\n  \
                   --no-koi            Disable opportunistic Koi route/offer/readiness integration\n  \
                   --foreground, -f    Keep server attached in the foreground instead of detaching\n  \
                   --no-open           Start/check the server without opening a browser tab"
            );
            ExitCode::SUCCESS
        }
        CliAction::Launch {
            addr,
            read_only,
            no_mdns,
            no_koi,
            foreground,
            no_open,
        } => {
            run_launch(addr, read_only, no_mdns, no_koi, foreground, no_open, opts).await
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

/// Parses global CLI formatting and blob I/O flags (`--json`, `--compact`, `--out`, `--in`, `--raw`)
/// anywhere in `argv` and dispatches `s2 serve`, `s2 launch`, `s2 mcp`, or an `S2Engine` invocation.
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
                    "Usage: `s2 serve [--bind 127.0.0.1:{DEFAULT_SERVE_PORT}] [--port <port>] [--read-only] [--no-mdns] [--no-koi]`"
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
        no_koi,
    })
}

fn parse_launch_args(args: &[String]) -> Result<CliAction, (String, Option<String>)> {
    let mut bind_addr: Option<SocketAddr> = None;
    let mut port_override: Option<u16> = None;
    let mut read_only = false;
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
                    "Usage: `s2 launch [--bind 127.0.0.1:{DEFAULT_SERVE_PORT}] [--port <port>] [--read-only] [--no-mdns] [--no-koi] [--foreground] [--no-open]`"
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
        no_mdns,
        no_koi,
        foreground,
        no_open,
    })
}

async fn run_serve(
    addr: SocketAddr,
    read_only: bool,
    no_mdns: bool,
    no_koi: bool,
    opts: CliOptions,
) -> ExitCode {
    let engine = Arc::new(native_engine_with_koi(!no_koi));
    let serve_opts = ServeOptions { read_only };
    let card_mode = if read_only { CardMode::Ro } else { CardMode::Rw };

    let mdns_handle = if no_mdns {
        eprintln!("s2 mDNS advertising disabled (--no-mdns)");
        None
    } else {
        start_mdns_background(Arc::clone(&engine), card_mode, addr.port()).await
    };

    let koi_handle = if no_koi {
        eprintln!("s2 Koi integration disabled (--no-koi)");
        None
    } else {
        start_koi_background(Arc::clone(&engine), card_mode, addr.port()).await
    };

    let serve_result = s2_web::serve_with_options(engine, addr, serve_opts).await;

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

fn probe_running_console(addr: SocketAddr, allow_koi_https: bool) -> Option<String> {
    let host = local_console_host(addr);
    let summary: KoiSpaceSummary = http_client::http_get_json(
        &host,
        addr.port(),
        "/api/koi",
        Duration::from_millis(150),
        Duration::from_millis(500),
    )
    .ok()?;
    if allow_koi_https
        && summary.connected
        && let Some(url) = summary
            .s2_https_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(url.to_owned());
    }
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
    read_only: bool,
    no_mdns: bool,
    no_koi: bool,
) -> io::Result<u32> {
    let exe = std::env::current_exe()?;
    let mut cmd = Command::new(exe);
    cmd.arg("serve").arg("--bind").arg(addr.to_string());
    if read_only {
        cmd.arg("--read-only");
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

async fn wait_for_console_ready(addr: SocketAddr, allow_koi_https: bool, timeout: Duration) -> Option<String> {
    let deadline = Instant::now() + timeout;
    loop {
        let probed = tokio::task::spawn_blocking(move || probe_running_console(addr, allow_koi_https))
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

async fn run_launch(
    addr: SocketAddr,
    read_only: bool,
    no_mdns: bool,
    no_koi: bool,
    foreground: bool,
    no_open: bool,
    opts: CliOptions,
) -> ExitCode {
    let allow_koi_https = !no_koi;
    let existing = tokio::task::spawn_blocking(move || probe_running_console(addr, allow_koi_https))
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
                    wait_for_console_ready(addr, allow_koi_https, Duration::from_secs(10)).await
                {
                    let _ = open_browser_url(&url);
                }
            });
        }
        return run_serve(addr, read_only, no_mdns, no_koi, opts).await;
    }

    let pid = match spawn_detached_serve(addr, read_only, no_mdns, no_koi) {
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
    let ready_url = wait_for_console_ready(addr, allow_koi_https, Duration::from_secs(10))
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

/// Opportunistically registers S² with a local Koi daemon (MeshHttps `s2` route,
/// `s2-web` + `s2-mcp` offers, and periodic `s2.doctor` readiness evidence).
///
/// Silently returns `None` when Koi is absent or disabled (`S2_NO_KOI=1`).
async fn start_koi_background(
    engine: Arc<S2Engine>,
    mode: CardMode,
    port: u16,
) -> Option<(tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<()>)> {
    let init_engine = Arc::clone(&engine);
    let init_result = tokio::task::spawn_blocking(move || {
        let card = assemble_machine_card(init_engine.adapter().as_ref(), mode, u64::from(port))
            .ok()?;
        let registrar = KoiRegistrar::register(None, &card, port)?;
        Some((card, registrar))
    })
    .await;

    let (initial_card, registrar) = match init_result {
        Ok(Some(pair)) => pair,
        _ => return None,
    };

    let url_display = registrar.s2_https_url().unwrap_or("(no https route)");
    let space_display = if registrar.space_name().is_empty() {
        "local"
    } else {
        registrar.space_name()
    };
    eprintln!(
        "s2 koi registered {} (space={}, health={}, anomalies={})",
        url_display,
        space_display,
        initial_card.health.as_str(),
        initial_card.anomalies
    );

    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();

    let handle = tokio::spawn(async move {
        let registrar = Arc::new(registrar);
        let mut ticker = tokio::time::interval(MDNS_REFRESH_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await; // consume immediate initial tick

        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                _ = ticker.tick() => {
                    let refresh_engine = Arc::clone(&engine);
                    let refresh_registrar = Arc::clone(&registrar);
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Ok(new_card) = assemble_machine_card(
                            refresh_engine.adapter().as_ref(),
                            mode,
                            u64::from(port),
                        ) {
                            refresh_registrar.update_health(&new_card);
                        }
                    })
                    .await;
                }
            }
        }

        let shutdown_registrar = Arc::clone(&registrar);
        let _ = tokio::task::spawn_blocking(move || shutdown_registrar.shutdown()).await;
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
    if path.canonical != "system.clipboard" {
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

async fn execute_and_emit<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    tokens: &[String],
    opts: CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    if let Some(intercepted) = try_execute_clipboard_set(engine.as_ref(), tokens, &opts) {
        return match intercepted {
            Ok(resp) => emit_response(engine, resp, &opts, stdout, stderr).await,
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

    let response = match engine.execute_tokens(tokens) {
        Ok(resp) => resp,
        Err(err) => {
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    emit_response(engine, response, &opts, stdout, stderr).await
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
    opts: &CliOptions,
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
                    if let Err(err) = stdout.write_all(payload) {
                        if err.kind() != ErrorKind::BrokenPipe {
                            let formatted = render::render_cli_error(
                                &format!("failed to write raw blob to stdout: {err}"),
                                None,
                                opts.json,
                                opts.compact,
                            );
                            let _ = writeln!(stderr, "{formatted}");
                            return ExitCode::FAILURE;
                        }
                        return ExitCode::SUCCESS;
                    }
                    let _ = stdout.flush();
                    return ExitCode::SUCCESS;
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
                no_mdns: false,
                no_koi: false,
            }
        );

        let (_, act_help) = parse_cli_args(&args(&["serve", "--help"])).unwrap();
        assert_eq!(act_help, CliAction::ServeHelp);

        assert!(parse_cli_args(&args(&["serve", "--port", "notanumber"])).is_err());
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
                no_mdns: true,
                no_koi: true,
                foreground: true,
                no_open: true,
            }
        );

        let (_, act_help) = parse_cli_args(&args(&["launch", "--help"])).unwrap();
        assert_eq!(act_help, CliAction::LaunchHelp);
        assert!(parse_cli_args(&args(&["launch", "--bogus"])).is_err());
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
            &args(&["get", "clipboard"]),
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
}
