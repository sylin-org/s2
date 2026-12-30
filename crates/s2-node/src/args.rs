use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct CliOptions {
    pub(super) json: bool,
    pub(super) compact: bool,
    pub(super) out_path: Option<String>,
    pub(super) in_path: Option<String>,
    pub(super) raw: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CliAction {
    Startup(startup::Options),
    Logs(logs::Options),
    History(journal::Options),
    Usage(&'static str),
    Serve {
        files: logs::Files,
        addr: SocketAddr,
        read_only: bool,
        locked: bool,
        posture: Option<PolicyPosture>,
        no_mdns: bool,
        no_koi: bool,
    },
    ServeHelp,
    Launch {
        files: logs::Files,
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
    Execute {
        tokens: Vec<String>,
    },
}

/// Parses global CLI formatting and blob I/O flags (`--json`, `--compact`, `--out`, `--in`, `--raw`)
/// anywhere in `argv` and dispatches `s2 serve`, `s2 launch`, `s2 mcp`, `s2 setup`, or an `S2Engine` invocation.
pub(super) fn parse_cli_args(
    raw_args: &[String],
) -> Result<(CliOptions, CliAction), (String, Option<String>)> {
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
                    Some("Example: `s2 get clipboard.content image/png --out shot.png`".into()),
                ));
            };
            if val.is_empty() {
                return Err((
                    "empty value for `--out`".into(),
                    Some("Example: `s2 get clipboard.content image/png --out shot.png`".into()),
                ));
            }
            opts.out_path = Some(val.clone());
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--out=") {
            if val.is_empty() {
                return Err((
                    "empty value for `--out=`".into(),
                    Some("Example: `s2 get clipboard.content image/png --out=shot.png`".into()),
                ));
            }
            opts.out_path = Some(val.to_owned());
            i += 1;
        } else if arg == "--in" {
            let Some(val) = raw_args.get(i + 1) else {
                return Err((
                    "missing value for `--in`".into(),
                    Some(
                        "Example: `s2 set clipboard.content --in shot.png` or `--in -` for stdin"
                            .into(),
                    ),
                ));
            };
            if val.is_empty() {
                return Err((
                    "empty value for `--in`".into(),
                    Some(
                        "Example: `s2 set clipboard.content --in shot.png` or `--in -` for stdin"
                            .into(),
                    ),
                ));
            }
            opts.in_path = Some(val.clone());
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--in=") {
            if val.is_empty() {
                return Err((
                    "empty value for `--in=`".into(),
                    Some(
                        "Example: `s2 set clipboard.content --in=shot.png` or `--in=-` for stdin"
                            .into(),
                    ),
                ));
            }
            opts.in_path = Some(val.to_owned());
            i += 1;
        } else {
            tokens.push(raw_args[i].clone());
            i += 1;
        }
    }

    if tokens.is_empty() {
        tokens.push("this".into());
    }
    if let Some(first) = tokens.first_mut()
        && matches!(
            first.to_ascii_lowercase().as_str(),
            "install"
                | "uninstall"
                | "serve"
                | "launch"
                | "setup"
                | "history"
                | "mcp"
                | "logs"
                | "help"
        )
    {
        first.make_ascii_lowercase();
    }
    if let Some(first) = tokens.first() {
        let rest = &tokens[1..];
        let help = rest.iter().any(|f| f == "-h" || f == "--help");
        let action = match first.as_str() {
            "serve" if help => Some(CliAction::ServeHelp),
            "launch" if help => Some(CliAction::LaunchHelp),
            "mcp" if help => Some(CliAction::McpHelp),
            "setup" if help => Some(CliAction::SetupHelp),
            "install" | "uninstall" if help => Some(CliAction::Usage(startup::USAGE)),
            "install" | "uninstall" => Some(CliAction::Startup(startup::parse(
                first == "uninstall",
                rest,
            )?)),
            "logs" if help => Some(CliAction::Usage(logs::USAGE)),
            "logs" => Some(CliAction::Logs(logs::parse(rest)?)),
            "history" if help => Some(CliAction::Usage(journal::USAGE)),
            "history"
                if !cfg!(feature = "history")
                    || rest.first().is_none_or(|a| a.starts_with('-')) =>
            {
                Some(CliAction::History(journal::parse(rest)?))
            }
            _ => None,
        };
        if let Some(action) = action {
            return Ok((opts, action));
        }
        if first.eq_ignore_ascii_case("serve") {
            let action = parse_server_args(rest, false)?;
            return Ok((opts, action));
        }
        if first.eq_ignore_ascii_case("launch") {
            let action = parse_server_args(rest, true)?;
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

pub(super) fn parse_posture_arg(raw: &str) -> Result<PolicyPosture, (String, Option<String>)> {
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

fn parse_server_args(args: &[String], launch: bool) -> Result<CliAction, (String, Option<String>)> {
    let mut bind_addr: Option<SocketAddr> = None;
    let mut port_override: Option<u16> = None;
    let mut read_only = false;
    let mut locked = false;
    let mut posture: Option<PolicyPosture> = None;
    let mut no_mdns = false;
    let mut no_koi = false;
    let mut foreground = false;
    let mut no_open = false;
    let mut files = logs::Files::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-h" || arg == "--help" {
            return Ok(CliAction::ServeHelp);
        } else if launch && matches!(arg, "--foreground" | "-f") {
            foreground = true;
            i += 1;
        } else if launch && arg == "--no-open" {
            no_open = true;
            i += 1;
        } else if let Some(path) = arg
            .strip_prefix("--log-dir=")
            .or_else(|| arg.strip_prefix("--history="))
        {
            if path.is_empty() {
                return Err(("Expected a nonempty file or directory path".into(), None));
            }
            if arg.starts_with("--history=") {
                files.history = Some(path.into());
            } else {
                files.dir = Some(path.into());
            }
            i += 1;
        } else if matches!(arg, "--log-dir" | "--history") {
            let path = option_value(args.get(i + 1), arg)?;
            if arg == "--history" {
                files.history = Some(path.into());
            } else {
                files.dir = Some(path.into());
            }
            i += 2;
        } else if arg == "--no-log-file" {
            files.disabled = true;
            i += 1;
        } else if arg == "--bind" {
            let Some(val) = args.get(i + 1) else {
                return Err((
                    "missing value for `--bind`".into(),
                    Some(format!(
                        "Example: `s2 serve --bind 127.0.0.1:{DEFAULT_SERVE_PORT}`"
                    )),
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
            let command = if launch { "launch" } else { "serve" };
            return Err((
                format!("unexpected argument {arg} for s2 {command}"),
                Some(format!("See s2 {command} --help")),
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

    if files.disabled && files.dir.is_some() {
        return Err(("Choose --log-dir or --no-log-file".into(), None));
    }
    if launch {
        return Ok(CliAction::Launch {
            files,
            addr,
            read_only,
            locked,
            posture,
            no_mdns,
            no_koi,
            foreground,
            no_open,
        });
    }
    Ok(CliAction::Serve {
        files,
        addr,
        read_only,
        locked,
        posture,
        no_mdns,
        no_koi,
    })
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

pub(super) fn parse_port(raw: &str) -> Result<u16, (String, Option<String>)> {
    raw.parse::<u16>().map_err(|err| {
        (
            format!("invalid `--port` value `{raw}`: {err}"),
            Some("Provide a TCP port number between 0 and 65535.".into()),
        )
    })
}

pub(super) type ParseResult<T> = Result<T, (String, Option<String>)>;

pub(super) fn option_value<'a>(val: Option<&'a String>, flag: &str) -> ParseResult<&'a str> {
    val.map(String::as_str)
        .filter(|v| !v.is_empty() && !v.starts_with("--"))
        .ok_or_else(|| (format!("missing value for {flag}"), None))
}
