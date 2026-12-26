//! Per-stream login1 client. Cache the connection and session path, never the
//! authorization result. The system bus path is fixed even in a desktop shell.
use super::*;

#[cfg(target_os = "linux")]
const LOGIN: &str = "org.freedesktop.login1";
#[cfg(target_os = "linux")]
const SESSION: &str = "org.freedesktop.login1.Session";

/// Decode login1.Session.GetAll (a{sv}). Require every relevant property exactly
/// once, with the declared D-Bus type, before approving this particular frame.
fn allowed(msg: &DbusMessage, uid: u32) -> Result<bool, String> {
    if msg.signature.as_deref() != Some("a{sv}") {
        return Ok(false);
    }
    let b = &msg.body;
    let e = msg.endian;
    let mut pos = 0;
    let len = read_u32(b, &mut pos, e)? as usize;
    align_pos(b.len(), &mut pos, 8)?;
    if b.len() - pos != len {
        return Ok(false);
    }
    let mut seen = 0u8;
    while pos < b.len() {
        align_pos(b.len(), &mut pos, 8)?;
        let key = read_string(b, &mut pos, e)?;
        let sig = read_signature(b, &mut pos)?;
        let start = pos;
        skip_dbus_value(b, &mut pos, &sig, e, 0)?;
        let mut at = start;
        let (bit, valid) = match key.as_str() {
            "User" => {
                align_pos(b.len(), &mut at, 8)?;
                (1, sig == "(uo)" && read_u32(b, &mut at, e)? == uid)
            }
            "Seat" => {
                align_pos(b.len(), &mut at, 8)?;
                (2, sig == "(so)" && read_string(b, &mut at, e)? == "seat0")
            }
            "Type" => (4, sig == "s" && read_string(b, &mut at, e)? == "wayland"),
            "Class" => (8, sig == "s" && read_string(b, &mut at, e)? == "user"),
            "Remote" => (16, sig == "b" && read_u32(b, &mut at, e)? == 0),
            "Active" => (32, sig == "b" && read_u32(b, &mut at, e)? == 1),
            "LockedHint" => (64, sig == "b" && read_u32(b, &mut at, e)? == 0),
            _ => continue,
        };
        if !valid || seen & bit != 0 {
            return Ok(false);
        }
        seen |= bit;
    }
    Ok(seen == 127)
}

#[cfg(target_os = "linux")]
pub(crate) struct Guard {
    bus: std::os::unix::net::UnixStream,
    path: String,
    serial: u32,
}

#[cfg(target_os = "linux")]
impl Guard {
    pub(crate) fn connect(id: &str) -> Result<Self, String> {
        use std::io::Write;
        let mut bus = std::os::unix::net::UnixStream::connect("/run/dbus/system_bus_socket")
            .map_err(|e| e.to_string())?;
        let timeout = Some(Duration::from_secs(1));
        bus.set_read_timeout(timeout).map_err(|e| e.to_string())?;
        bus.set_write_timeout(timeout).map_err(|e| e.to_string())?;
        bus.write_all(&encode_dbus_external_auth(0))
            .map_err(|e| e.to_string())?;
        if !read_sasl_line(&mut bus)?.starts_with("OK ") {
            return Err("login1 authentication failed".into());
        }
        bus.write_all(b"BEGIN\r\n").map_err(|e| e.to_string())?;
        let mut guard = Self {
            bus,
            serial: 1,
            path: String::new(),
        };
        guard.exchange(&build_dbus_hello_call(1))?;
        let mut body = Vec::new();
        push_dbus_string(&mut body, id);
        let msg = guard.exchange(&build_dbus_method_call(
            guard.serial,
            LOGIN,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "GetSession",
            Some("s"),
            &body,
        ))?;
        if msg.signature.as_deref() != Some("o") {
            return Err("unexpected login1 session reply".into());
        }
        guard.path = parse_object_path_body(&msg.body, msg.endian)?;
        Ok(guard)
    }

    fn exchange(&mut self, request: &[u8]) -> Result<DbusMessage, String> {
        use std::io::Write;
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        self.bus.write_all(request).map_err(|e| e.to_string())?;
        loop {
            let msg = read_next_with_deadline(&mut self.bus, deadline, "checking login1")
                .map_err(|e| e.to_string())?;
            if msg.reply_serial == Some(self.serial) {
                self.serial = self
                    .serial
                    .checked_add(1)
                    .ok_or("login1 serial exhausted")?;
                return match msg.msg_type {
                    MSG_TYPE_METHOD_RETURN => Ok(msg),
                    _ => Err("login1 query failed".into()),
                };
            }
        }
    }

    pub(crate) fn check(&mut self, uid: u32) -> Result<(), String> {
        let mut body = Vec::new();
        push_dbus_string(&mut body, SESSION);
        let reply = self.exchange(&build_dbus_method_call(
            self.serial,
            LOGIN,
            &self.path,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some("s"),
            &body,
        ))?;
        if !allowed(&reply, uid)? {
            return Err("no active unlocked local Wayland session".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn properties(locked: Option<bool>) -> DbusMessage {
        let mut body = vec![0; 8];
        fn entry(body: &mut Vec<u8>, key: &str, sig: &str) {
            pad_to(body, 8);
            push_dbus_string(body, key);
            body.push(sig.len() as u8);
            body.extend_from_slice(sig.as_bytes());
            body.push(0);
            pad_to(body, type_alignment(sig).unwrap());
        }
        entry(&mut body, "User", "(uo)");
        body.extend_from_slice(&1000u32.to_le_bytes());
        push_dbus_string(&mut body, "/user");
        entry(&mut body, "Seat", "(so)");
        push_dbus_string(&mut body, "seat0");
        push_dbus_string(&mut body, "/seat");
        for (key, value) in [("Class", "user"), ("Type", "wayland"), ("State", "active")] {
            entry(&mut body, key, "s");
            push_dbus_string(&mut body, value);
        }
        for (key, flag) in [
            ("Active", Some(true)),
            ("Remote", Some(false)),
            ("LockedHint", locked),
        ] {
            if let Some(flag) = flag {
                entry(&mut body, key, "b");
                body.extend_from_slice(&u32::from(flag).to_le_bytes());
            }
        }
        let len = (body.len() - 8) as u32;
        body[..4].copy_from_slice(&len.to_le_bytes());
        DbusMessage {
            endian: Endian::Little,
            msg_type: MSG_TYPE_METHOD_RETURN,
            serial: 1,
            reply_serial: Some(1),
            path: None,
            interface: None,
            member: None,
            error_name: None,
            signature: Some("a{sv}".into()),
            body,
        }
    }

    #[test]
    fn requires_authoritative_unlocked_session_on_every_read() {
        let mut ok = properties(Some(false));
        assert!(allowed(&ok, 1000).unwrap());
        assert!(!allowed(&ok, 1001).unwrap());
        assert!(!allowed(&properties(Some(true)), 1000).unwrap());
        assert!(!allowed(&properties(None), 1000).unwrap());
        while ok.body.pop().is_some() {
            assert!(!allowed(&ok, 1000).unwrap_or(false));
        }
    }
}
