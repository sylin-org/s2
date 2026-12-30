//! Shared logind evidence for machine services. Never borrow a desktop bus.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut values = text
        .lines()
        .filter_map(|s| s.split_once('='))
        .filter(|(k, _)| *k == key);
    let value = values.next()?.1;
    values.next().is_none().then_some(value)
}

#[cfg(any(target_os = "linux", test))]
fn local_uid(seat: &str, session: &str) -> Option<u32> {
    let uid = field(seat, "ACTIVE_UID")?.parse::<u32>().ok()?;
    (uid > 0
        && uid < u32::MAX
        && field(session, "UID")? == uid.to_string()
        && field(session, "SEAT")? == "seat0"
        && field(session, "REMOTE")? == "0"
        && field(session, "CLASS")? == "user"
        && field(session, "ACTIVE")? == "1"
        && field(session, "STATE")? == "active"
        && matches!(field(session, "TYPE")?, "wayland" | "x11"))
    .then_some(uid)
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalSeat {
    pub uid: u32,
    pub gid: u32,
    pub session: String,
    pub kind: String,
    pub display: Option<String>,
    pub desktop: Option<String>,
}

#[cfg(target_os = "linux")]
pub(crate) fn active() -> Option<LocalSeat> {
    use std::{fs, os::unix::fs::MetadataExt, path::Path};
    fn record(path: &Path) -> Option<String> {
        let m = path.symlink_metadata().ok()?;
        if !m.is_file() || m.uid() != 0 || m.mode() & 0o022 != 0 || m.len() > 65536 {
            return None;
        }
        fs::read_to_string(path).ok()
    }
    let seats = Path::new("/run/systemd/seats");
    if fs::read_dir(seats).ok()?.take(2).count() != 1 {
        return None;
    }
    let seat = record(&seats.join("seat0"))?;
    let name = field(&seat, "ACTIVE")?;
    if name.is_empty() || !name.bytes().all(|v| v.is_ascii_alphanumeric()) {
        return None;
    }
    let session = record(&Path::new("/run/systemd/sessions").join(name))?;
    let uid = local_uid(&seat, &session)?;
    let m = fs::symlink_metadata(format!("/run/user/{uid}")).ok()?;
    if !m.is_dir() || m.uid() != uid || m.mode() & 0o077 != 0 || m.gid() == 0 {
        return None;
    }
    Some(LocalSeat {
        uid,
        gid: m.gid(),
        session: name.into(),
        kind: field(&session, "TYPE")?.into(),
        display: field(&session, "DISPLAY").map(str::to_owned),
        desktop: field(&session, "DESKTOP").map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_active_local_graphical_users_match_the_seat() {
        let seat = "ACTIVE_UID=1001\n";
        let s =
            "UID=1001\nACTIVE=1\nSTATE=active\nCLASS=user\nREMOTE=0\nSEAT=seat0\nTYPE=wayland\n";
        assert_eq!(local_uid(seat, s), Some(1001));
        assert_eq!(local_uid(seat, &s.replace("wayland", "x11")), Some(1001));
        for (a, b) in [
            ("1001", "1002"),
            ("user", "greeter"),
            ("REMOTE=0", "REMOTE=1"),
            ("wayland", "tty"),
            ("seat0", "seat1"),
            ("active", "closing"),
            ("ACTIVE=1", "ACTIVE=0"),
        ] {
            assert_eq!(local_uid(seat, &s.replace(a, b)), None);
        }
        assert_eq!(local_uid(seat, &format!("{s}UID=1001\n")), None);
        assert_eq!(local_uid("ACTIVE_UID=0", &s.replace("1001", "0")), None);
    }
}
