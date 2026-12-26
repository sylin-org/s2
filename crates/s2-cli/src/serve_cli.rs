use super::*;

#[cfg(target_os = "linux")]
pub(super) async fn run_protected(socket: &str, fqdn: &str, koi_uid: u32, read_only: bool) -> ExitCode {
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
pub(super) async fn run_protected(_: &str, _: &str, _: u32, _: bool) -> ExitCode {
    eprintln!("serve-protected requires a Linux Unix socket and peer credentials");
    ExitCode::FAILURE
}

pub(super) async fn run_serve(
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
pub(super) async fn run_launch(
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
