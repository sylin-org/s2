//! Generate the same plan for preview and application. No shell parses CLI input.
use super::*;
use args::{ParseResult, option_value};
use std::{fs, path::PathBuf};

pub const USAGE: &str = "s2 install [--user|--machine] [--read-only] [--port N] [--posture NAME] [--apply]\ns2 uninstall [--user|--machine] [--apply]";
const MARKER: &str = "# Managed by s2 install";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    remove: bool,
    machine: bool,
    apply: bool,
    server: Vec<String>,
}

pub fn parse(remove: bool, args: &[String]) -> ParseResult<Options> {
    let mut machine = None;
    let mut apply = false;
    let mut read_only = false;
    let mut port = DEFAULT_SERVE_PORT;
    let mut posture = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--user" | "--machine" if machine.is_none() => machine = Some(arg == "--machine"),
            "--apply" => apply = true,
            "--read-only" if !remove => read_only = true,
            "--posture" if !remove => {
                posture = Some(args::parse_posture_arg(option_value(args.next(), arg)?)?)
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
    if read_only {
        server.push("--read-only".into())
    }
    if let Some(p) = posture {
        server.extend(["--posture".into(), p.as_str().into()]);
    }
    Ok(Options {
        remove,
        machine: machine.unwrap_or(false),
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
            "'S2-Machine'",
            "New-ScheduledTaskTrigger -AtStartup",
            "New-ScheduledTaskPrincipal -UserId 'SYSTEM' -LogonType ServiceAccount -RunLevel Highest",
        )
    } else {
        (
            "('S2-' + $identity.User.Value)",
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
        r#"$old = Get-ScheduledTask -TaskPath '\' -TaskName $name -ErrorAction SilentlyContinue
if ($old -and $old.Description -ne 'Managed by s2 install') { throw 'Task name already in use' }
"#,
    );
    if opts.remove {
        script.push_str("if ($old) { $old | Stop-ScheduledTask; $old | Unregister-ScheduledTask -Confirm:$false }\n");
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
if ($old) {{ $old | Stop-ScheduledTask }}
Register-ScheduledTask -TaskPath '\' -TaskName $name -Description 'Managed by s2 install' -Action $action -Principal $principal -Settings $settings -Trigger $trigger -Force | Start-ScheduledTask
"#,
            powershell(&action)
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
    let server = opts.server.join(" ");
    let mut commands = vec![];
    let mut cron = None;
    let (file, definition) = match os {
        "windows" => (PathBuf::new(), windows(opts, exe, vars)),
        "linux" => {
            let path = if machine {
                "/etc/systemd/system/s2.service".into()
            } else {
                home.join(".config/systemd/user/s2.service")
            };
            let target = if machine { "multi-user" } else { "default" };
            let mut unit = format!(
                "{MARKER}\n[Unit]\nDescription=S2 local server\n[Service]\nType=simple\nUMask=0077\n"
            );
            for (k, v) in vars {
                unit += &format!("Environment={}\n", systemd(&format!("{k}={v}")));
            }
            unit += &format!(
                "ExecStart={} {server}\nRestart=on-failure\n[Install]\nWantedBy={target}.target\n",
                systemd(&format!(":{exe}"))
            );
            let ctl = |args: &[&str]| {
                let mut command = vec!["/usr/bin/systemctl".to_string()];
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
                commands.push(ctl(&["enable", "--now", "s2.service"]));
            }
            (path, unit)
        }
        "freebsd" => {
            let path = if machine {
                "/usr/local/etc/rc.d/s2".into()
            } else {
                home.join(".local/etc/rc.d/s2")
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
                script += "export HOME=/root\n. /etc/rc.subr\nname=s2\nrcvar=s2_enable\nload_rc_config s2\n: ${s2_enable:=NO}\nif [ \"$1\" = start ] && ! checkyesno s2_enable; then exit 0; fi\n";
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
            script += &format!(
                r#"case "$1" in
start) exec /usr/sbin/daemon -f -r -P "$pidfile" -- {} {server} ;;
stop) if [ -f "$pidfile" ]; then /usr/bin/pkill -L -F "$pidfile" -x daemon; fi ;;
*) exit 64 ;;
esac
"#,
                quoted(exe)
            );
            commands.push(vec![
                path.to_string_lossy().into_owned(),
                if opts.remove { "stop" } else { "start" }.into(),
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
    let read = Command::new("/usr/bin/crontab")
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
    let mut child = Command::new("/usr/bin/crontab")
        .arg("-")
        .stdin(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(desired.as_bytes())?;
    checked(child.wait()?)
}

fn apply(plan: &Plan, opts: &Options) -> io::Result<()> {
    if cfg!(windows) {
        return checked(
            Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    &plan.definition,
                ])
                .status()?,
        );
    }
    if opts.machine && Command::new("/usr/bin/id").arg("-u").output()?.stdout != b"0\n" {
        return Err(io::Error::other("Run as root for --machine"));
    }
    if opts.remove {
        if !plan.file.symlink_metadata()?.is_file()
            || !fs::read_to_string(&plan.file)?
                .lines()
                .take(2)
                .any(|l| l == MARKER)
        {
            return Err(io::Error::other("Refusing to remove an unmanaged file"));
        }
    } else {
        fs::create_dir_all(plan.file.parent().unwrap())?;
        let mut file = fs::OpenOptions::new();
        file.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            file.mode(if cfg!(target_os = "freebsd") {
                0o700
            } else {
                0o600
            });
        }
        file.open(&plan.file)?
            .write_all(plan.definition.as_bytes())?;
    }
    if let Some(entry) = &plan.cron {
        update_cron(entry, opts.remove)?;
    }
    for (index, args) in plan.commands.iter().enumerate() {
        checked(Command::new(&args[0]).args(&args[1..]).status()?)?;
        if opts.remove && index == 0 {
            fs::remove_file(&plan.file)?;
        }
    }
    Ok(())
}

pub fn run(opts: Options) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let exe = exe
        .to_str()
        .ok_or_else(|| io::Error::other("Expected UTF-8 executable path"))?;
    let home = if opts.machine || cfg!(windows) {
        PathBuf::new()
    } else {
        state_dir()?.parent().unwrap().to_owned()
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
    if [exe, &home.to_string_lossy()]
        .into_iter()
        .chain(vars.iter().map(|(_, v)| v.as_str()))
        .any(|s| s.chars().any(char::is_control))
    {
        return Err(io::Error::other(
            "Invalid control character in startup configuration",
        ));
    }
    if opts.machine && !opts.remove {
        println!("Use an administrator-owned binary and token file for machine startup.");
    }
    let plan = plan(std::env::consts::OS, &opts, exe, &home, &vars)?;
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
        apply(&plan, &opts)?;
    } else {
        println!("No changes made. Add --apply to proceed.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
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
