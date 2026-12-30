#![forbid(unsafe_code)]

mod args;
use args::{CliAction, CliOptions, parse_cli_args};
mod journal;
mod logs;
mod serve_cli;
mod startup;
use serve_cli::{run_launch, run_serve};
mod exec;
use exec::{emit_proto_schema, execute_and_emit_with_tty, media_output_extension};
mod watch_cli;
use watch_cli::{stream_watch, write_and_flush};
#[cfg(feature = "history")]
mod history_cli;

mod koi_lifecycle;
mod mcp;
mod render;
mod setup;

use futures_util::StreamExt;
use s2_engine::{
    PipelineSpec, S2Command, S2Engine, S2OutputFormat, S2Response, SystemAdapter, WatchSpec,
    WireFormat, assemble_machine_card, parse_tokens,
};
use s2_fleet::http_client;
use s2_fleet::{MdnsAdvertiser, MdnsFleetProvider};
use s2_spec::{
    CapabilityPolicy, CardMode, KoiSpaceSummary, NamespacePath, NamespaceValue, PolicyPosture,
    ResourcePath,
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

fn native_adapter(foreground: bool) -> Arc<dyn SystemAdapter> {
    #[cfg(any(windows, target_os = "linux", target_os = "freebsd"))]
    fn owner<T>(adapter: T, foreground: bool, configure: impl FnOnce(T) -> T) -> Arc<T> {
        Arc::new(if foreground {
            configure(adapter)
        } else {
            adapter
        })
    }
    #[cfg(windows)]
    {
        owner(
            s2_adapter_windows::WindowsAdapter::new(),
            foreground,
            s2_adapter_windows::WindowsAdapter::with_foreground_actions,
        )
    }
    #[cfg(target_os = "linux")]
    {
        owner(
            s2_adapter_linux::LinuxAdapter::new(),
            foreground,
            s2_adapter_linux::LinuxAdapter::with_foreground_actions,
        )
    }
    #[cfg(target_os = "freebsd")]
    {
        owner(
            s2_adapter_freebsd::FreeBsdAdapter::new(),
            foreground,
            s2_adapter_freebsd::FreeBsdAdapter::with_foreground_actions,
        )
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "freebsd")))]
    {
        Arc::new(s2_engine::FixtureAdapter)
    }
}

fn build_policy_with_posture_override(posture: Option<PolicyPosture>) -> CapabilityPolicy {
    apply_posture(CapabilityPolicy::load_or_default(), posture)
}

fn apply_posture(mut policy: CapabilityPolicy, posture: Option<PolicyPosture>) -> CapabilityPolicy {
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
    S2Engine::with_fleet_and_policy(native_adapter(false), Arc::new(fleet), policy)
}

fn native_engine() -> S2Engine {
    native_engine_with_koi(true, None)
}

const DEFAULT_SERVE_PORT: u16 = 7722;
const MDNS_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

#[tokio::main]
async fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    run_cli(&raw_args).await
}

fn is_version_request(raw_args: &[String]) -> bool {
    let mut args = raw_args
        .iter()
        .filter(|a| !matches!(a.as_str(), "--json" | "--compact"));
    matches!(args.next().map(String::as_str), Some("--version" | "-V")) && args.next().is_none()
}

async fn run_cli(raw_args: &[String]) -> ExitCode {
    let json_errors = raw_args.iter().any(|a| a == "--json");
    let compact = raw_args.iter().any(|a| a == "--compact");
    if is_version_request(raw_args) {
        if json_errors {
            println!(
                "{}",
                json!({"name":"s2","version":env!("CARGO_PKG_VERSION")})
            );
        } else {
            println!("s2 {}", env!("CARGO_PKG_VERSION"));
        }
        return ExitCode::SUCCESS;
    }
    if let Err(msg) = ensure_supported_os() {
        let formatted = render::render_cli_error(&msg, None, json_errors, compact);
        let _ = writeln!(io::stderr(), "{formatted}");
        return ExitCode::FAILURE;
    }

    let (opts, action) = match parse_cli_args(raw_args) {
        Ok(parsed) => parsed,
        Err((msg, hint)) => {
            let formatted = render::render_cli_error(&msg, hint.as_deref(), json_errors, compact);
            let _ = writeln!(io::stderr(), "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    match action {
        CliAction::Usage(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        CliAction::Startup(plan) => report_result(startup::run(plan, opts.json), &opts),
        CliAction::Logs(config) => report_result(logs::show(config, opts.json).await, &opts),
        CliAction::History(query) => report_result(journal::show(query, opts.json), &opts),
        CliAction::ServeHelp => {
            let _ = writeln!(
                io::stdout(),
                "Usage: s2 serve [--bind <host:port>] [--port <port>] [--read-only] [--locked] [--posture <local_only|trusted_mesh|mesh_ops|open_lan_read>] [--no-mdns] [--no-koi] [--log-dir DIR | --no-log-file] [--history PATH]\n\n\
                 Options:\n  \
                   --bind <addr>      Socket address to bind (default: 127.0.0.1:{DEFAULT_SERVE_PORT})\n  \
                   --port, -p <port>  TCP port to listen on (overrides bind port; default: {DEFAULT_SERVE_PORT})\n  \
                   --read-only, --ro  Block live mutations (allow plan) and advertise mode=ro via mDNS\n  \
                   --locked           Start with the runtime safety lock engaged (toggleable from localhost only)\n  \
                   --posture <name>   Override capability posture (local_only | trusted_mesh | mesh_ops | open_lan_read)\n  \
                   --no-mdns          Disable LAN mDNS (_s2._tcp.local.) MachineCard advertising (automatically skipped on loopback binds)\n  \
                   --log-dir <dir>    Write bounded server logs here (default: platform log directory)\n  \
                   --no-log-file      Disable server log files\n  \
                   --history <path>   Record snapshots every five minutes (requires --features history)\n  \
                   --no-koi           Disable opportunistic Koi route/offer/readiness integration\n\n\
                 Unified API:\n  \
                   GET  /api/v1/s2?c=card | packages | get%20update | watch%20update\n  \
                   POST /api/v1/s2  {{\"c\": \"fleet/all update plan install\"}}"
            );
            ExitCode::SUCCESS
        }
        CliAction::Serve {
            files,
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
            run_serve(addr, serve_opts, posture, no_mdns, no_koi, opts, files).await
        }
        CliAction::LaunchHelp => {
            let _ = writeln!(
                io::stdout(),
                "Usage: s2 launch [--bind <host:port>] [--port <port>] [--read-only] [--locked] [--posture <local_only|trusted_mesh|mesh_ops|open_lan_read>] [--no-mdns] [--no-koi] [--log-dir DIR | --no-log-file] [--history PATH] [--foreground] [--no-open]\n\n\
                 Starts the S² web console (or reuses an already-running instance on the target port)\n\
                 and opens it in your default browser.\n\n\
                 Options:\n  \
                   --bind <addr>       Socket address to bind (default: 127.0.0.1:{DEFAULT_SERVE_PORT})\n  \
                   --port, -p <port>   TCP port to listen on (overrides bind port; default: {DEFAULT_SERVE_PORT})\n  \
                   --read-only, --ro   Block live mutations (allow plan) and advertise mode=ro via mDNS\n  \
                   --locked            Start with the runtime safety lock engaged (toggleable from localhost only)\n  \
                   --posture <name>    Override capability posture (local_only | trusted_mesh | mesh_ops | open_lan_read)\n  \
                   --no-mdns           Disable LAN mDNS (_s2._tcp.local.) MachineCard advertising (automatically skipped on loopback binds)\n  \
                   --no-koi            Disable opportunistic Koi route/offer/readiness integration\n  \
                   --log-dir <dir>    Write bounded server logs here (default: platform log directory)\n  \
                   --no-log-file      Disable server log files\n  \
                   --history <path>   Record snapshots every five minutes (requires --features history)\n  \
                   --foreground, -f    Keep server attached in the foreground instead of detaching\n  \
                   --no-open           Start/check the server without opening a browser tab"
            );
            ExitCode::SUCCESS
        }
        CliAction::Launch {
            files,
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
                addr, serve_opts, posture, no_mdns, no_koi, foreground, no_open, opts, files,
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
                   --read-only, --ro  Block live mutations via s2_exec (allow plans) and set readOnlyHint=true\n  \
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
            let fleet = MdnsFleetProvider::new();
            let adapter = native_adapter(true);
            let engine = Arc::new(S2Engine::with_fleet_and_policy(
                adapter,
                Arc::new(fleet),
                build_policy_with_posture_override(None),
            ));
            let mut stdout = io::stdout();
            let mut stderr = io::stderr();
            let stdout_is_tty = stdout.is_terminal();
            execute_and_emit_with_tty(
                &engine,
                &tokens,
                opts,
                &mut stdout,
                &mut stderr,
                stdout_is_tty,
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests;

fn report_result(result: io::Result<()>, opts: &CliOptions) -> ExitCode {
    if let Err(error) = result {
        eprintln!(
            "{}",
            render::render_cli_error(&error.to_string(), None, opts.json, opts.compact)
        );
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
#[path = "../../test_support.rs"]
mod test_support;
