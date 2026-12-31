//! Follow the previous local hostname only. Never synthesize peer mappings.
use crate::command::{PROBE_TIMEOUT, command_in_path, run_cmd_capture};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

pub(super) fn follow_rename(old: &str, new: &str, message: &mut String) {
    // The kernel rename has already succeeded. A failed projection must not
    // hide that fact, nor prevent another independent projection from updating.
    for (source, result) in [
        (
            "/etc/hosts",
            update_hosts(Path::new("/etc/hosts"), old, new).map_err(|e| e.to_string()),
        ),
        ("Avahi", update_avahi(old, new)),
    ] {
        match result {
            Ok(true) => {
                let _ = write!(message, " Updated {source}.");
            }
            Ok(false) => {}
            Err(err) => {
                let _ = write!(message, " Warning: {source} was not updated ({err}).");
            }
        }
    }
}

fn replace_aliases(input: &str, old: &str, new: &str) -> String {
    if matches!(
        old.to_ascii_lowercase().as_str(),
        "localhost" | "localhost.localdomain" | "ip6-localhost" | "ip6-loopback"
    ) {
        return input.to_owned();
    }
    let mut output = String::with_capacity(input.len());
    for line in input.split_inclusive('\n') {
        let names = line.split_once('#').map_or(line, |(s, _)| s);
        let mut fields = names.split_ascii_whitespace();
        if !matches!(fields.next(), Some("127.0.1.1" | "127.0.0.1" | "::1")) {
            output.push_str(line);
            continue;
        }
        let mut present = fields.clone().any(|name| name.eq_ignore_ascii_case(new));
        for token in names.split_inclusive(|c: char| c.is_ascii_whitespace()) {
            let name = token.trim_ascii_end();
            if name.eq_ignore_ascii_case(old) {
                if !present || old.eq_ignore_ascii_case(new) {
                    output.push_str(new);
                    present = true;
                }
                output.push_str(&token[name.len()..]);
            } else {
                output.push_str(token);
            }
        }
        output.push_str(&line[names.len()..]);
    }
    output
}

fn update_hosts(path: &Path, old: &str, new: &str) -> io::Result<bool> {
    let metadata = match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        result => result?,
    };
    if !metadata.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let original = fs::read_to_string(path)?;
    let changed = replace_aliases(&original, old, new);
    if changed == original {
        return Ok(false);
    }
    // Stage next to the file so a failed write cannot truncate the resolver database.
    let temp = path.with_file_name(format!(".s2-hosts-{}", std::process::id()));
    let mut file = fs::File::create_new(&temp)?;
    let result = (|| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, chown};
            chown(&temp, Some(metadata.uid()), Some(metadata.gid()))?;
        }
        file.set_permissions(metadata.permissions())?;
        file.write_all(changed.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if !path.symlink_metadata()?.is_file() || fs::read_to_string(path)? != original {
            return Err(io::Error::other("file changed during rename"));
        }
        fs::rename(&temp, path)?;
        Ok(true)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn avahi_call(args: &[&str]) -> Result<String, String> {
    let mut call = vec![
        "--system",
        "--auto-start=no",
        "call",
        "org.freedesktop.Avahi",
        "/",
        "org.freedesktop.Avahi.Server",
    ];
    call.extend_from_slice(args);
    let out = run_cmd_capture("busctl", &call, PROBE_TIMEOUT)?;
    if !out.success {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn update_avahi(old: &str, new: &str) -> Result<bool, String> {
    if !command_in_path("busctl") || !Path::new("/run/dbus/system_bus_socket").exists() {
        return Ok(false);
    }
    let owner = run_cmd_capture(
        "busctl",
        &[
            "--system",
            "call",
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            "s",
            "org.freedesktop.Avahi",
        ],
        PROBE_TIMEOUT,
    )?;
    if !owner.success {
        return Err(String::from_utf8_lossy(&owner.stderr).trim().to_owned());
    }
    if owner.stdout.trim_ascii() == b"b false" {
        return Ok(false);
    }
    let config = match fs::read_to_string("/etc/avahi/avahi-daemon.conf") {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.to_string()),
    };
    reconcile_avahi(&config, old, new, avahi_call)
}

fn reconcile_avahi(
    config: &str,
    old: &str,
    new: &str,
    call: impl Fn(&[&str]) -> Result<String, String>,
) -> Result<bool, String> {
    if config.lines().any(|line| {
        line.split_once('=')
            .is_some_and(|(key, value)| key.trim() == "host-name" && !value.trim().is_empty())
    }) {
        return Ok(false);
    }
    let matches = |reply: &str, name: &str| reply.eq_ignore_ascii_case(&format!("s \"{name}\""));
    if !matches(&call(&["GetHostName"])?, old) {
        return Ok(false);
    }
    call(&["SetHostName", "s", new])?;
    if !matches(&call(&["GetHostName"])?, new) {
        return Err("the advertised hostname differs from the requested name".into());
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_previous_local_name_changes() {
        let before = "127.0.0.1 localhost\n 127.0.1.1\tdept.internal  OLD\talias # old\r\n::1 localhost old\n192.0.2.1 old\n# old\n127.0.1.1 old-box old.lab";
        let after = "127.0.0.1 localhost\n 127.0.1.1\tdept.internal  new\talias # old\r\n::1 localhost new\n192.0.2.1 old\n# old\n127.0.1.1 old-box old.lab";
        assert_eq!(replace_aliases(before, "old", "new"), after);
        assert_eq!(replace_aliases(after, "old", "new"), after);
        assert_eq!(replace_aliases(before, "localhost", "new"), before);
        assert_eq!(
            replace_aliases("127.0.1.1 old new", "old", "new"),
            "127.0.1.1  new"
        );
    }

    #[test]
    fn avahi_follows_only_an_inherited_name_and_checks_the_result() {
        let name = std::cell::RefCell::new("old".to_string());
        let call = |args: &[&str]| match args {
            ["GetHostName"] => Ok(format!("s \"{}\"", name.borrow())),
            ["SetHostName", "s", next] => {
                name.replace(next.to_string());
                Ok(String::new())
            }
            _ => panic!("unexpected Avahi action"),
        };
        assert!(!reconcile_avahi("host-name = old", "old", "new", |_| panic!()).unwrap());
        assert!(!reconcile_avahi("", "different", "new", call).unwrap());
        assert!(reconcile_avahi("#host-name=example", "old", "new", call).unwrap());
        assert_eq!(name.borrow().as_str(), "new");
        assert!(!reconcile_avahi("", "old", "new", call).unwrap());
        assert!(reconcile_avahi("", "old", "new", |_| Ok("s \"old\"".into())).is_err());
    }
}
