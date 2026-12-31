//! Generate the same plan for preview and application. No shell parses CLI input.
use super::*;
#[cfg(target_os = "linux")]
mod steamos;
#[cfg(unix)]
mod unix;

#[cfg(windows)]
fn verify_windows(path: &Path) -> io::Result<()> {
    let status = Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("startup/verify-machine.ps1"),
        ])
        .env("S2_VERIFY_MACHINE_EXE", path)
        .output()?;
    if !status.status.success() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Unsafe or unverifiable machine executable. Install the binary under administrator-owned Program Files with no writable parents or reparse points, then retry.",
        ));
    }
    Ok(())
}

use args::{ParseResult, option_value};
use std::{fs, path::PathBuf};

pub const USAGE: &str = "s2 install [--user|--machine] [--read-only] [--port N|--bind HOST:PORT] [--posture NAME] [--open-firewall (NixOS)] [--check|--apply]\ns2 uninstall [--user|--machine] [--apply]";
use s2_engine::registration::{self, MARKER, managed};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    remove: bool,
    machine: bool,
    open_firewall: bool,
    apply: bool,
    server: Vec<String>,
}

pub fn parse(remove: bool, args: &[String]) -> ParseResult<Options> {
    let mut machine = None;
    let mut open_firewall = false;
    let mut apply = false;
    let mut check = false;
    let mut read_only = false;
    let mut port = DEFAULT_SERVE_PORT;
    let mut posture = None;
    let mut bind = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--user" | "--machine" if machine.is_none() => machine = Some(arg == "--machine"),
            "--open-firewall" if !remove => open_firewall = true,
            "--apply" if !check => apply = true,
            "--check" if !apply => check = true,
            "--read-only" if !remove => read_only = true,
            "--posture" if !remove => {
                posture = Some(args::parse_posture_arg(option_value(args.next(), arg)?)?)
            }
            "--bind" if !remove => {
                let addr = option_value(args.next(), arg)?
                    .parse::<SocketAddr>()
                    .map_err(|_| ("Expected a socket address".to_string(), None))?;
                if addr.port() == 0 {
                    return Err(("Choose a fixed port".into(), None));
                }
                bind = Some(addr);
            }
            "--port" if !remove => {
                port = args::parse_port(option_value(args.next(), arg)?)?;
                if port == 0 {
                    return Err(("Choose a fixed port for unattended startup".into(), None));
                }
            }
            _ => return Err((USAGE.into(), None)),
        }
    }
    let mut server = vec!["serve".into(), "--port".into(), port.to_string()];
    if let Some(addr) = bind {
        server = vec!["serve".into(), "--bind".into(), addr.to_string()]
    }
    if read_only {
        server.push("--read-only".into())
    }
    if let Some(p) = posture {
        server.extend(["--posture".into(), p.as_str().into()]);
    }
    Ok(Options {
        remove,
        machine: machine.unwrap_or(false),
        open_firewall,
        apply,
        server,
    })
}

fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}
fn powershell(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
fn systemd(value: &str) -> String {
    format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
    )
}

struct Plan {
    file: PathBuf,
    definition: String,
    commands: Vec<Vec<String>>,
    cron: Option<String>,
}

fn windows(opts: &Options, exe: &str, vars: &[(&str, String)]) -> String {
    let (name, trigger, principal) = if opts.machine {
        (
            &format!("'{}'", registration::MACHINE_TASK),
            "New-ScheduledTaskTrigger -AtStartup",
            "New-ScheduledTaskPrincipal -UserId 'SYSTEM' -LogonType ServiceAccount -RunLevel Highest",
        )
    } else {
        (
            &format!(
                "('{}' + $identity.User.Value)",
                registration::USER_TASK_PREFIX
            ),
            "New-ScheduledTaskTrigger -AtLogOn -User $identity.Name",
            "New-ScheduledTaskPrincipal -UserId $identity.Name -LogonType Interactive",
        )
    };
    let mut script = format!(
        r#"$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$name = {name}
"#
    );
    if opts.machine {
        script.push_str("if (!([Security.Principal.WindowsPrincipal]::new($identity)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Run as Administrator for --machine' }\n");
    }
    script.push_str(
        &r#"$old = Get-ScheduledTask -TaskPath '\' -TaskName $name -ErrorAction SilentlyContinue
if ($old -and $old.Description -cne '__DESCRIPTION__') { throw 'Task name already in use' }
function Stop-ManagedServer {
    # Task Scheduler can leave the native child of the environment wrapper
    # alive. Pin handles before stopping the exact registered launcher.
    $action = $old.Actions[0]
    $servers = @()
    if ($old.State -eq 'Running' -and $action.Arguments -match ' -EncodedCommand ([A-Za-z0-9+/=]+)$') {
        $launch = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($Matches[1]))
        foreach ($parent in Get-CimInstance Win32_Process -Filter "Name='powershell.exe'") {
            if ($parent.ExecutablePath -ne $action.Execute -or !$parent.CommandLine -or
                !$parent.CommandLine.EndsWith($action.Arguments)) { continue }
            $owner = (Invoke-CimMethod -InputObject $parent -MethodName GetOwnerSid).Sid
            $expected = if ($name -eq '__MACHINE__') { 'S-1-5-18' } else { $identity.User.Value }
            if ($owner -ne $expected) { continue }
            foreach ($child in Get-CimInstance Win32_Process -Filter "ParentProcessId=$($parent.ProcessId)") {
                if (!$child.ExecutablePath -or $child.CreationDate -lt $parent.CreationDate) { continue }
                $path = $child.ExecutablePath.Replace("'", "''")
                if (!$launch.Contains("& '$path' serve ")) { continue }
                $server = Get-Process -Id $child.ProcessId -ErrorAction SilentlyContinue
                if ($server -and $server.Handle -and $server.Path -eq $child.ExecutablePath) {
                    $servers += $server
                }
            }
        }
    }
    $old | Stop-ScheduledTask
    foreach ($server in $servers) {
        if (!$server.WaitForExit(1000)) { $server.Kill(); $server.WaitForExit(5000) | Out-Null }
    }
}
"#.replace("__DESCRIPTION__", registration::TASK_DESCRIPTION).replace("__MACHINE__", registration::MACHINE_TASK),
    );
    if opts.remove {
        script.push_str(
            "if ($old) { Stop-ManagedServer; $old | Unregister-ScheduledTask -Confirm:$false }\n",
        );
    } else {
        let mut action = String::new();
        for (key, value) in vars {
            action += &format!("$env:{key} = {}; ", powershell(value))
        }
        action += &format!(
            "& {} {}; exit $LASTEXITCODE",
            powershell(exe),
            opts.server.join(" ")
        );
        script += &format!(
            r#"$command = {}
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($command))
$action = New-ScheduledTaskAction -Execute "$PSHOME\powershell.exe" -Argument "-NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand $encoded"
$trigger = {trigger}
$principal = {principal}
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
if ($old) {{ Stop-ManagedServer }}
Register-ScheduledTask -TaskPath '\' -TaskName $name -Description '{}' -Action $action -Principal $principal -Settings $settings -Trigger $trigger -Force | Start-ScheduledTask
"#,
            powershell(&action),
            registration::TASK_DESCRIPTION
        );
    }
    script
}

fn plan(
    os: &str,
    opts: &Options,
    exe: &str,
    home: &Path,
    vars: &[(&str, String)],
) -> io::Result<Plan> {
    let machine = opts.machine;
    let mut environment = vars.to_vec();
    if os != "nixos" {
        environment.push((
            registration::SCOPE,
            if machine { "machine" } else { "user" }.into(),
        ));
    }
    let vars = environment.as_slice();
    if opts.open_firewall && os != "nixos" {
        return Err(io::Error::other(
            "--open-firewall is for the NixOS module only",
        ));
    }
    let mut server = opts.server.join(" ");
    if machine && os != "windows" {
        server.push_str(" --log-dir /var/log/s2");
    }
    let mut commands = vec![];
    let mut cron = None;
    let (file, definition) = match os {
        "windows" => (PathBuf::new(), windows(opts, exe, vars)),
        "nixos" => {
            if !vars.is_empty() {
                return Err(io::Error::other(
                    "Set Koi overrides in the NixOS configuration, not in a public Nix store derivation",
                ));
            }
            let mut module = format!("{MARKER}\n{{ lib, pkgs, ... }}:\n{{\n");
            if !opts.remove {
                let release = exe
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace("${", "\\${");
                let command = format!("{} {server}", systemd(exe));
                let escaped = command
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('$', "\\$");
                module += &format!(
                    r#"  environment.systemPackages = [
    (pkgs.runCommandLocal "s2-cli" {{
      src = builtins.path {{ path = /. + "{release}"; name = "s2-release"; }};
    }} ''
      install -Dm0555 "$src" "$out/bin/s2"
    '')
  ];
  systemd.services.s2 = {{
    description = "S2 Semantic Substrate daemon";
    after = [ "network-online.target" "koi.service" ];
    wants = [ "network-online.target" ];
    wantedBy = [ "multi-user.target" ];
    environment.S2_STARTUP_SCOPE = "machine";
    environment.PATH = lib.mkForce "/run/current-system/sw/bin:/nix/var/nix/profiles/default/bin";
    serviceConfig = {{
      ExecStart = "{escaped}";
      Restart = "on-failure";
      RestartSec = 3;
      StateDirectory = "s2";
      LogsDirectory = "s2";
      StateDirectoryMode = "0700";
      LogsDirectoryMode = "0700";
      UMask = "0077";
    }};
  }};
"#
                );
                if opts.open_firewall {
                    let port = opts.server[2].rsplit(':').next().unwrap();
                    module += &format!("  networking.firewall.allowedTCPPorts = [ {port} ];\n")
                }
            }
            module += "}\n";
            (registration::NIXOS.into(), module)
        }
        "openrc" | "runit" => {
            if !machine {
                return Err(io::Error::other(
                    "Use --machine or configure a user supervisor.",
                ));
            }
            let mut body = if os == "openrc" {
                format!("#!/sbin/openrc-run\n{MARKER}\n")
            } else {
                format!("#!/bin/sh\n{MARKER}\n")
            };
            body += "umask 077\nexport S2_STATE_DIR=/var/lib/s2 S2_LOG_DIR=/var/log/s2\n";
            for (k, v) in vars {
                body += &format!("export {k}={}\n", quoted(v))
            }
            if os == "openrc" {
                body += &format!(
                    "command={}\ncommand_args={}\ncommand_background=yes\npidfile=/run/s2.pid\ndepend() {{ need net; }}\n",
                    quoted(exe),
                    quoted(&server)
                );
                commands.push(vec![
                    "rc-service".into(),
                    "s2".into(),
                    if opts.remove { "stop" } else { "restart" }.into(),
                ]);
                commands.push(vec![
                    "rc-update".into(),
                    if opts.remove { "del" } else { "add" }.into(),
                    "s2".into(),
                    "default".into(),
                ]);
                (registration::OPENRC.into(), body)
            } else {
                body += &format!("exec {} {server}\n", quoted(exe));
                commands.push(vec![
                    "sv".into(),
                    "-w".into(),
                    "15".into(),
                    if opts.remove { "down" } else { "restart" }.into(),
                    registration::RUNIT_LINK.into(),
                ]);
                (registration::RUNIT.into(), body)
            }
        }
        "linux" => {
            let path = if machine {
                registration::SYSTEM_UNIT.into()
            } else {
                home.join(registration::USER_UNIT)
            };
            let target = if machine { "multi-user" } else { "default" };
            let mounts = if machine && exe == "/opt/s2/bin/s2" {
                "RequiresMountsFor=/opt/s2/bin\n"
            } else {
                ""
            };
            let mut unit = format!(
                "{MARKER}\n[Unit]\nDescription=S2 local server\n{mounts}[Service]\nType=simple\nUMask=0077\n"
            );
            if machine {
                unit += "StateDirectory=s2\nLogsDirectory=s2\nStateDirectoryMode=0700\nLogsDirectoryMode=0700\n"
            }
            for (k, v) in vars {
                unit += &format!("Environment={}\n", systemd(&format!("{k}={v}")));
            }
            unit += &format!(
                "ExecStart={} {server}\nRestart=on-failure\n[Install]\nWantedBy={target}.target\n",
                systemd(&format!(":{exe}"))
            );
            let ctl = |args: &[&str]| {
                let mut command = vec!["systemctl".to_string()];
                if !machine {
                    command.push("--user".into());
                }
                command.extend(args.iter().map(|s| s.to_string()));
                command
            };
            if opts.remove {
                commands.push(ctl(&["disable", "--now", "s2.service"]));
            }
            commands.push(ctl(&["daemon-reload"]));
            if !opts.remove {
                commands.push(ctl(&["enable", "s2.service"]));
                commands.push(ctl(&["restart", "s2.service"]));
            }
            (path, unit)
        }
        "freebsd" => {
            let path = if machine {
                registration::RC_SYSTEM.into()
            } else {
                home.join(registration::RC_USER)
            };
            let pid = if machine {
                "/var/run/s2.pid".into()
            } else {
                home.join(".local/etc/rc.d/s2.pid")
            };
            let mut script = format!(
                "#!/bin/sh\n{MARKER}\n# PROVIDE: s2\n# REQUIRE: NETWORKING LOGIN\n# KEYWORD: shutdown\numask 077\npidfile={}\n",
                quoted(&pid.to_string_lossy())
            );
            for (k, v) in vars {
                script += &format!("export {k}={}\n", quoted(v));
            }
            if machine {
                script += "export S2_STATE_DIR=/var/db/s2 S2_LOG_DIR=/var/log/s2\n";
                if !opts.remove {
                    commands.push(vec!["/usr/sbin/sysrc".into(), "s2_enable=YES".into()]);
                }
            } else {
                if path.to_string_lossy().contains('%') {
                    return Err(io::Error::other("Cron paths cannot contain %"));
                }
                cron = Some(format!(
                    "@reboot {} start {MARKER}",
                    quoted(&path.to_string_lossy())
                ));
            }
            script += ". /etc/rc.subr\nname=s2\ncommand=/usr/sbin/daemon\n";
            if machine {
                script += "rcvar=s2_enable\nload_rc_config s2\n";
            }
            script += &format!(
                "command_args={}\nrun_rc_command \"$1\"\n",
                quoted(&format!(
                    "-f -r -P {} -- {} {server}",
                    quoted(&pid.to_string_lossy()),
                    quoted(exe)
                ))
            );
            commands.push(vec![
                path.to_string_lossy().into_owned(),
                if opts.remove { "stop" } else { "restart" }.into(),
            ]);
            if machine && opts.remove {
                commands.push(vec![
                    "/usr/sbin/sysrc".into(),
                    "-x".into(),
                    "s2_enable".into(),
                ]);
            }
            (path, script)
        }
        _ => return Err(io::Error::other("Unsupported startup platform")),
    };
    Ok(Plan {
        file,
        definition,
        commands,
        cron,
    })
}

fn checked(status: std::process::ExitStatus) -> io::Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Startup command failed ({status})"
        )))
    }
}

fn update_cron(entry: &str, remove: bool) -> io::Result<()> {
    let read = Command::new(tool("crontab")?)
        .arg("-l")
        .env("LC_ALL", "C")
        .output()?;
    if !read.status.success() && !String::from_utf8_lossy(&read.stderr).contains("no crontab for") {
        return Err(io::Error::other("Cannot read current crontab"));
    }
    let mut desired = String::from_utf8(read.stdout)
        .map_err(io::Error::other)?
        .lines()
        .filter(|line| *line != entry)
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    if !remove {
        desired += entry;
        desired.push('\n');
    }
    let mut child = Command::new(tool("crontab")?)
        .arg("-")
        .stdin(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(desired.as_bytes())?;
    checked(child.wait()?)
}

fn tool(name: &str) -> io::Result<PathBuf> {
    let path = Path::new(name);
    if path.is_absolute() {
        return Ok(path.into());
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .chain(
            [
                "/usr/sbin",
                "/sbin",
                "/usr/bin",
                "/bin",
                "/usr/local/sbin",
                "/usr/local/bin",
                "/run/current-system/sw/bin",
                "/run/current-system/profile/bin",
            ]
            .map(PathBuf::from),
        )
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| io::Error::other(format!("Missing supervisor utility {name}")))
}

fn write_unit(plan: &Plan) -> io::Result<()> {
    let path = &plan.file;
    fs::create_dir_all(path.parent().unwrap())?;
    let staging = path.with_extension(format!("s2-{}", std::process::id()));
    let mut file = fs::File::create_new(&staging)?;
    let result = (|| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(
                if plan.definition.starts_with("#!") {
                    0o755
                } else {
                    0o600
                },
            ))?;
        }
        file.write_all(plan.definition.as_bytes())?;
        file.sync_all()?;
        drop(file);
        managed(path)?;
        fs::rename(&staging, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(staging);
    }
    result
}

#[cfg(target_os = "linux")]
fn platform(machine: bool) -> io::Result<&'static str> {
    use s2_adapter_linux::InitSystem;
    if machine && Path::new("/etc/NIXOS").exists() {
        return Ok("nixos");
    }
    if machine && Path::new("/etc/guix").exists() {
        return Err(io::Error::other(
            "Declare s2 serve in the NixOS system configuration or Guix Shepherd services and reconfigure the host",
        ));
    }
    match InitSystem::detect() {
        InitSystem::Systemd => Ok("linux"),
        InitSystem::OpenRc => Ok("openrc"),
        InitSystem::Runit => Ok("runit"),
        InitSystem::Shepherd | InitSystem::S6 | InitSystem::Unknown => Err(io::Error::other(
            "No supported init detected. Configure s2 serve with the native supervisor.",
        )),
    }
}
#[cfg(not(target_os = "linux"))]
fn platform(_: bool) -> io::Result<&'static str> {
    Ok(std::env::consts::OS)
}

fn apply(plan: &Plan, opts: &Options, json: bool, source: &Path, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    if opts.machine && !opts.remove {
        if source != target {
            return Err(io::Error::other("Unexpected machine executable"));
        }
        verify_windows(target)?;
    }
    if cfg!(windows) {
        return checked(
            Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    &plan.definition,
                ])
                .stdout(if json {
                    Stdio::null()
                } else {
                    Stdio::inherit()
                })
                .status()?,
        );
    }
    if opts.machine && Command::new(tool("id")?).arg("-u").output()?.stdout != b"0\n" {
        return Err(io::Error::other("Run as root for --machine"));
    }
    let exists = managed(&plan.file)?;
    let pending = removal_marker(plan);
    let interrupted = if let Some(path) = &pending {
        managed(path)?
    } else {
        false
    };
    if interrupted && (!opts.remove || exists) {
        return Err(io::Error::other(
            "Unfinished systemd removal. Finish uninstall before installing.",
        ));
    }
    if opts.remove && !exists && !interrupted {
        return Ok(());
    }
    #[cfg(unix)]
    if opts.machine && !opts.remove {
        #[cfg(target_os = "linux")]
        if target == Path::new(steamos::BIN) {
            steamos::preflight()?;
            steamos::configure(false)?;
        }
        unix::prepare(source, target)?;
    }
    if plan.file == Path::new(registration::NIXOS) {
        write_unit(plan)?;
        if !json {
            println!(
                "Managed NixOS module written. Include ./s2.nix in imports and activate with nixos-rebuild switch."
            );
        }
        return Ok(());
    }
    let runit = plan.file == Path::new(registration::RUNIT);
    let link = Path::new(registration::RUNIT_LINK);
    if runit
        && link.symlink_metadata().is_ok()
        && link.canonicalize()? != Path::new("/etc/sv/s2").canonicalize()?
    {
        return Err(io::Error::other("Unmanaged runit service"));
    }
    if !opts.remove {
        if opts.machine {
            for p in [
                if cfg!(target_os = "freebsd") {
                    "/var/db/s2"
                } else {
                    "/var/lib/s2"
                },
                "/var/log/s2",
            ] {
                let mut dir = fs::DirBuilder::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    dir.mode(0o700);
                }
                dir.recursive(true).create(p)?;
            }
        }
        write_unit(plan)?;
        #[cfg(unix)]
        if runit && !link.exists() {
            std::os::unix::fs::symlink("/etc/sv/s2", link)?;
        }
    }
    if let Some(entry) = &plan.cron {
        update_cron(entry, opts.remove)?;
    }
    activate(plan, opts.remove, |args| {
        checked(
            Command::new(tool(&args[0])?)
                .args(&args[1..])
                .stdout(if json {
                    Stdio::null()
                } else {
                    Stdio::inherit()
                })
                .status()?,
        )
    })?;
    #[cfg(target_os = "linux")]
    if opts.machine && opts.remove && steamos::detected() {
        steamos::configure(true)?;
    }
    if opts.remove
        && let Some(marker) = pending
        && managed(&marker)?
    {
        fs::remove_file(marker)?;
    }
    Ok(())
}

// Keep the owned unit outside systemd's *.service namespace until both
// daemon-reload and any persistence cleanup have completed.
fn removal_marker(plan: &Plan) -> Option<PathBuf> {
    plan.commands
        .first()
        .filter(|c| c[0] == "systemctl")
        .map(|_| plan.file.with_extension("service.removing"))
}

fn activate(
    plan: &Plan,
    remove: bool,
    mut run: impl FnMut(&[String]) -> io::Result<()>,
) -> io::Result<()> {
    let marker = removal_marker(plan);
    let resume = remove
        && marker
            .as_ref()
            .map(|p| managed(p))
            .transpose()?
            .unwrap_or(false);
    if resume && managed(&plan.file)? {
        return Err(io::Error::other("Conflicting systemd registrations"));
    }
    for (index, args) in plan.commands.iter().enumerate().skip(usize::from(resume)) {
        run(args).map_err(|error| io::Error::new(error.kind(),format!(
            "Startup step {} ({}) failed. Registration may have changed. Check the supervisor before retrying. {error}", index + 1, args[0]
        )))?;
        if remove
            && (index == 0 && args[0] == "systemctl"
                || index + 1 == plan.commands.len() && args[0] != "systemctl")
        {
            if !managed(&plan.file)? {
                return Err(io::Error::other(
                    "Managed registration disappeared during removal",
                ));
            }
            if plan.file == Path::new(registration::RUNIT) {
                fs::remove_file(registration::RUNIT_LINK)?;
            }
            if let Some(ref path) = marker {
                if managed(path)? {
                    return Err(io::Error::other("Removal already in progress"));
                }
                fs::rename(&plan.file, path)?;
            } else {
                fs::remove_file(&plan.file)?;
            }
        }
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn seat_account(raw: &str) -> io::Result<String> {
    let valid = |s: &str| s.parse::<u32>().is_ok_and(|id| (1..u32::MAX).contains(&id));
    if raw
        .split_once(':')
        .is_some_and(|(u, g)| valid(u) && valid(g))
    {
        Ok(raw.to_owned())
    } else {
        Err(io::Error::other(
            "S2_WLROOTS_USER requires a non-root UID:GID",
        ))
    }
}

pub fn run(opts: Options, json: bool) -> io::Result<()> {
    let source = std::env::current_exe()?;
    let os = platform(opts.machine)?;
    let install = opts.machine && !opts.remove;
    #[cfg(unix)]
    let target = if install {
        unix::select(&source)?
    } else {
        source.clone()
    };
    #[cfg(windows)]
    let target = {
        if install {
            verify_windows(&source)?;
        }
        source.clone()
    };
    #[cfg(target_os = "linux")]
    if install && target == Path::new(steamos::BIN) {
        steamos::preflight()?;
        if !json {
            println!(
                "SteamOS · persistent /opt executable, login PATH and atomic update keep list"
            );
        }
    }
    let staged = source != target;
    let exe = target
        .to_str()
        .ok_or_else(|| io::Error::other("Expected UTF-8 executable path"))?;
    let home = if opts.machine || cfg!(windows) {
        PathBuf::new()
    } else {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| io::Error::other("User install requires HOME"))?
    };
    let mut vars = vec![];
    if !opts.remove {
        for key in ["KOI_URL", "KOI_TOKEN_FILE", "KOI_DISABLED"] {
            if let Ok(value) = std::env::var(key)
                && !value.is_empty()
            {
                if key == "KOI_URL"
                    && (value.contains(['@', '?', '#'])
                        || http_client::parse_peer_url(&value).is_err())
                {
                    return Err(io::Error::other(
                        "Use a plain KOI_URL without credentials or query parameters",
                    ));
                }
                vars.push((key, value));
            }
        }
    }
    // Carry the existing single-seat opt-in only for Linux machine installs.
    // The adapter still checks ownership, seat activity and lock state at use.
    #[cfg(target_os = "linux")]
    if opts.machine
        && !opts.remove
        && let Some(raw) = std::env::var_os("S2_WLROOTS_USER")
    {
        vars.push(("S2_WLROOTS_USER", seat_account(&raw.to_string_lossy())?));
    }
    if [exe, &home.to_string_lossy()]
        .into_iter()
        .chain(vars.iter().map(|(_, v)| v.as_str()))
        .any(|s| s.chars().any(char::is_control))
    {
        return Err(io::Error::other(
            "Invalid control character in startup configuration",
        ));
    }
    if !json && opts.machine && !opts.remove {
        println!(
            "Machine executable · {} {}",
            if staged {
                "stage atomically at"
            } else {
                "use protected path"
            },
            exe
        );
        println!("Use an administrator-owned token file for machine startup.");
    }
    let plan = plan(os, &opts, exe, &home, &vars)?;
    if json {
        if opts.apply {
            apply(&plan, &opts, true, &source, &target)?;
        }
        println!(
            "{}",
            json!({"action":if opts.remove{"uninstall"}else{"install"},"scope":if opts.machine{"machine"}else{"user"},"applied":opts.apply,"executable":(!opts.remove).then_some(exe),"stage_executable":staged,
        "definition":if opts.remove && !cfg!(windows){None}else{Some(&plan.definition)},"file":plan.file,"commands":plan.commands,"cron":plan.cron,
        "activation":(plan.file==Path::new(registration::NIXOS)).then_some("nixos-rebuild switch")})
        );
        return Ok(());
    }
    println!(
        "{} {} startup",
        if opts.apply { "Applying" } else { "Preview of" },
        if opts.machine { "machine" } else { "user" }
    );
    if !cfg!(windows) {
        println!(
            "{} {}",
            if opts.remove { "Remove" } else { "Create" },
            plan.file.display()
        );
    }
    if !opts.remove || cfg!(windows) {
        print!("{}", plan.definition);
    }
    if let Some(cron) = &plan.cron {
        println!(
            "{} crontab entry {cron}",
            if opts.remove { "Remove" } else { "Add" }
        );
    }
    for cmd in &plan.commands {
        println!("{}", cmd.join(" "));
    }
    if opts.apply {
        apply(&plan, &opts, false, &source, &target)?;
    } else {
        println!("No changes made. Add --apply to proceed.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_and_apply_select_the_same_executable() {
        let opts = |flag: &str| parse(false, &["--machine".into(), flag.into()]).unwrap();
        assert!(parse(false, &["--check".into(), "--apply".into()]).is_err());
        for os in ["linux", "openrc", "runit", "freebsd", "nixos", "windows"] {
            let exe = if os == "windows" {
                r"C:\Program Files\S2\s2.exe"
            } else {
                "/usr/local/libexec/s2/s2"
            };
            let render = |flag: &str| {
                plan(os, &opts(flag), exe, Path::new("/"), &[])
                    .unwrap()
                    .definition
            };
            let preview = render("--check");
            assert!(preview.contains(exe), "{os}");
            if os == "nixos" {
                assert!(preview.contains("environment.systemPackages"));
                assert!(
                    preview.contains("builtins.path { path = /. + \"/usr/local/libexec/s2/s2\"")
                );
                assert!(preview.contains("$out/bin/s2"));
            }
            assert_eq!(preview, render("--apply"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn machine_task_rejects_user_writable_and_unverifiable_paths() {
        verify_windows(Path::new(r"C:\Windows\System32\cmd.exe")).unwrap();
        assert!(verify_windows(&std::env::temp_dir().join("s2-missing.exe")).is_err());
        assert!(verify_windows(Path::new(r"relative\s2.exe")).is_err());
    }

    #[test]
    fn persistent_machine_binary_orders_its_mount_only_for_machine_units() {
        for machine in [false, true] {
            let flags = if machine { "--machine" } else { "--user" };
            let opts = parse(false, &[flags.into()]).unwrap();
            let p = plan("linux", &opts, "/opt/s2/bin/s2", Path::new("/"), &[]).unwrap();
            assert_eq!(
                p.definition.contains("RequiresMountsFor=/opt/s2/bin\n"),
                machine
            );
            assert!(p.definition.contains("/opt/s2/bin/s2"));
        }
    }

    #[test]
    fn linux_machine_seat_opt_in_survives_unit_generation() {
        let opts = parse(false, &["--machine".into()]).unwrap();
        for invalid in ["0:1", "1:0", "1", "1:2:3", "1:2\n", "1:4294967295"] {
            assert!(seat_account(invalid).is_err());
        }
        let vars = [("S2_WLROOTS_USER", seat_account("1234:2345").unwrap())];
        let p = plan("linux", &opts, "/usr/local/bin/s2", Path::new("/"), &vars).unwrap();
        assert!(
            p.definition
                .contains("Environment=\"S2_WLROOTS_USER=1234:2345\"")
        );
    }
    #[test]
    fn native_units_are_managed_and_replaceable() {
        let opts = parse(false, &["--machine".into()]).unwrap();
        for (os, marker) in [
            ("nixos", "systemd.services.s2"),
            ("openrc", "command_background=yes"),
            ("runit", "exec "),
            ("linux", "StateDirectory=s2"),
            ("freebsd", "run_rc_command \"$1\""),
        ] {
            let p = plan(os, &opts, "/usr/local/bin/s2", Path::new("/"), &[]).unwrap();
            assert!(
                p.definition.contains(marker) && p.definition.contains("--log-dir /var/log/s2")
            );
        }
    }
    #[test]
    fn windows_replacement_and_removal_stop_only_the_managed_child() {
        for remove in [false, true] {
            let opts = parse(remove, &["--user".into()]).unwrap();
            let script = windows(&opts, "s2.exe", &[]);
            assert!(script.contains("if ($old) { Stop-ManagedServer"));
            assert!(script.contains("CommandLine.EndsWith($action.Arguments)"));
            assert!(script.contains("ParentProcessId=$($parent.ProcessId)"));
            assert!(script.contains("Contains(\"& '$path' serve "));
        }
    }
    #[test]
    fn reinstall_updates_only_managed_units() {
        let opts = parse(false, &["--machine".into()]).unwrap();
        let mut p = plan("linux", &opts, "/usr/local/bin/s2", Path::new("/"), &[]).unwrap();
        p.file = crate::test_support::unique_path("s2.service");
        write_unit(&p).unwrap();
        p.definition.push_str("# revised");
        write_unit(&p).unwrap();
        assert_eq!(fs::read_to_string(&p.file).unwrap(), p.definition);
        fs::write(&p.file, "unmanaged").unwrap();
        assert!(write_unit(&p).is_err());
        fs::remove_file(p.file).unwrap();
    }
    #[test]
    fn interrupted_systemd_uninstall_resumes_at_reload() {
        let opts = parse(true, &["--user".into()]).unwrap();
        let mut p = plan("linux", &opts, "/bin/s2", Path::new("/"), &[]).unwrap();
        p.file = crate::test_support::unique_path("retry.service");
        write_unit(&p).unwrap();
        let marker = removal_marker(&p).unwrap();
        assert!(
            activate(&p, true, |args| {
                if args.last().unwrap() == "daemon-reload" {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            })
            .is_err()
        );
        assert!(managed(&marker).unwrap() && !p.file.exists());
        let mut calls = 0;
        activate(&p, true, |args| {
            assert_eq!(args.last().unwrap(), "daemon-reload");
            calls += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, 1);
        fs::remove_file(marker).unwrap();
    }
    #[test]
    fn interruption_and_foreign_replacement_are_not_reported_as_success() {
        let opts = parse(false, &["--user".into()]).unwrap();
        let mut p = plan("linux", &opts, "/bin/s2", Path::new("/"), &[]).unwrap();
        p.file = crate::test_support::unique_path("activation.service");
        assert!(p.definition.contains("S2_STARTUP_SCOPE=user"));
        write_unit(&p).unwrap();
        let mut count = 0;
        let error = activate(&p, false, |_| {
            count += 1;
            if count == 2 {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(count, 2);
        assert!(managed(&p.file).unwrap());
        assert!(activate(&p, true, |_| fs::write(&p.file, "foreign")).is_err());
        assert_eq!(fs::read_to_string(&p.file).unwrap(), "foreign");
        fs::remove_file(p.file).unwrap();
    }
    #[test]
    fn startup_plans_and_cli_flags() {
        for scope in ["--user", "--machine"] {
            let opts = parse(
                false,
                &[
                    scope,
                    "--port",
                    "9000",
                    "--posture",
                    "local_only",
                    "--read-only",
                ]
                .map(String::from),
            )
            .unwrap();
            assert!(!opts.apply);
            for (os, marker) in [
                ("windows", "Register-ScheduledTask"),
                ("linux", "[Service]"),
                ("freebsd", "/usr/sbin/daemon"),
            ] {
                let p = plan(
                    os,
                    &opts,
                    "/opt/My App/s2",
                    Path::new("/home/test"),
                    &[
                        ("KOI_TOKEN_FILE", "/private/it's here".into()),
                        ("KOI_URL", "http://127.0.0.1:5641".into()),
                    ],
                )
                .unwrap();
                for part in [
                    marker,
                    "serve --port 9000 --read-only --posture local_only",
                    "KOI_TOKEN_FILE",
                    "KOI_URL",
                ] {
                    assert!(p.definition.contains(part), "{part}");
                }
                let remove = parse(true, &[scope, "--apply"].map(String::from)).unwrap();
                assert!(remove.apply);
                let removal = plan(os, &remove, "s2", Path::new("/home/test"), &[]).unwrap();
                assert_eq!(removal.file, p.file);
                assert!(
                    removal
                        .commands
                        .iter()
                        .flatten()
                        .any(|arg| arg == "stop" || arg == "disable")
                        || removal.definition.contains("Unregister-ScheduledTask")
                );
            }
        }
        assert!(parse(false, &["--machine", "--user"].map(String::from)).is_err());
        assert!(parse(true, &["--port", "7"].map(String::from)).is_err());
    }
}
