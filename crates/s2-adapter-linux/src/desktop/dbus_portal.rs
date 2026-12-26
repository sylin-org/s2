//! Pure-Rust `#![forbid(unsafe_code)]` D-Bus wire protocol v1 client over `UnixStream`
//! for `org.freedesktop.portal.Screenshot` (`xdg-desktop-portal`) and GVariant text parser.

use super::{RemoveFileOnDrop, maybe_crop_to_monitor};
use s2_engine::S2Error;
use s2_spec::DisplayMonitorRecord;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[cfg(any(unix, test))]
use std::io::Read;

const PORTAL_RESPONSE_TIMEOUT: Duration = Duration::from_secs(6);

// ============================================================================
// PURE-RUST GVARIANT TEXT PARSER (MUTTER DISPLAYCONFIG & XDG PORTAL MONITOR)
// ============================================================================

const MAX_GVARIANT_DEPTH: usize = 64;

#[derive(Debug, Clone)]
pub(crate) enum GVariant {
    Str(String),
    Bool(bool),
    Num(f64),
    Null,
    Tuple(Vec<GVariant>),
    Array(Vec<GVariant>),
    Dict(Vec<(GVariant, GVariant)>),
    Variant(Box<GVariant>),
}

impl GVariant {
    pub(crate) fn unwrap_variant(&self) -> &Self {
        match self {
            Self::Variant(inner) => inner.unwrap_variant(),
            other => other,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self.unwrap_variant() {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self.unwrap_variant() {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub(crate) fn as_f64(&self) -> Option<f64> {
        match self.unwrap_variant() {
            Self::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub(crate) fn as_i32(&self) -> Option<i32> {
        self.as_f64()
            .filter(|v| v.is_finite() && *v >= f64::from(i32::MIN) && *v <= f64::from(i32::MAX))
            .map(|v| v.trunc() as i32)
    }

    pub(crate) fn as_u32(&self) -> Option<u32> {
        self.as_f64()
            .filter(|v| v.is_finite() && *v >= 0.0 && *v <= f64::from(u32::MAX))
            .map(|v| v.trunc() as u32)
    }

    pub(crate) fn as_tuple(&self) -> Option<&[GVariant]> {
        match self.unwrap_variant() {
            Self::Tuple(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[GVariant]> {
        match self.unwrap_variant() {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub(crate) fn dict_get(&self, key: &str) -> Option<&GVariant> {
        match self.unwrap_variant() {
            Self::Dict(entries) => entries
                .iter()
                .find(|(k, _)| k.as_str() == Some(key))
                .map(|(_, v)| v),
            _ => None,
        }
    }
}

struct GVariantParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> GVariantParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_type_annotation(&mut self, depth: usize) -> bool {
        if depth == 0 {
            return false;
        }
        let Some(b) = self.peek() else {
            return false;
        };
        match b {
            b'a' | b'm' => {
                self.pos += 1;
                self.skip_type_annotation(depth - 1)
            }
            b'(' => {
                self.pos += 1;
                while let Some(next) = self.peek() {
                    if next == b')' {
                        self.pos += 1;
                        return true;
                    }
                    if !self.skip_type_annotation(depth - 1) {
                        return false;
                    }
                }
                false
            }
            b'{' => {
                self.pos += 1;
                if !self.skip_type_annotation(depth - 1) || !self.skip_type_annotation(depth - 1) {
                    return false;
                }
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    true
                } else {
                    false
                }
            }
            b'b' | b'y' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'h' | b'd' | b's' | b'o'
            | b'g' | b'v' | b'*' | b'?' | b'r' => {
                self.pos += 1;
                true
            }
            _ => false,
        }
    }

    fn parse_value(&mut self, depth: usize) -> Option<GVariant> {
        if depth == 0 {
            return None;
        }
        self.skip_ws();
        if self.peek() == Some(b'@') {
            self.pos += 1;
            if !self.skip_type_annotation(depth - 1) {
                return None;
            }
            self.skip_ws();
        }
        match self.peek()? {
            b'(' => self.parse_tuple(depth - 1),
            b'[' => self.parse_array(depth - 1),
            b'{' => self.parse_dict(depth - 1),
            b'<' => {
                self.pos += 1;
                let inner = self.parse_value(depth - 1)?;
                self.skip_ws();
                if self.peek() != Some(b'>') {
                    return None;
                }
                self.pos += 1;
                Some(GVariant::Variant(Box::new(inner)))
            }
            b'\'' | b'"' => self.parse_string().map(GVariant::Str),
            b'-' | b'+' | b'0'..=b'9' => self.parse_number().map(GVariant::Num),
            b'a'..=b'z' | b'A'..=b'Z' => self.parse_keyword_or_typed(depth - 1),
            _ => None,
        }
    }

    fn parse_tuple(&mut self, depth: usize) -> Option<GVariant> {
        self.pos += 1; // '('
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b')') {
            self.pos += 1;
            return Some(GVariant::Tuple(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.peek() == Some(b')') {
                        self.pos += 1;
                        return Some(GVariant::Tuple(items));
                    }
                }
                b')' => {
                    self.pos += 1;
                    return Some(GVariant::Tuple(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Option<GVariant> {
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(GVariant::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        self.pos += 1;
                        return Some(GVariant::Array(items));
                    }
                }
                b']' => {
                    self.pos += 1;
                    return Some(GVariant::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_dict(&mut self, depth: usize) -> Option<GVariant> {
        self.pos += 1; // '{'
        self.skip_ws();
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(GVariant::Dict(entries));
        }
        loop {
            let key = self.parse_value(depth)?;
            self.skip_ws();
            match self.peek()? {
                b':' => {
                    self.pos += 1;
                    let val = self.parse_value(depth)?;
                    entries.push((key, val));
                    self.skip_ws();
                    match self.peek()? {
                        b',' => {
                            self.pos += 1;
                            self.skip_ws();
                            if self.peek() == Some(b'}') {
                                self.pos += 1;
                                return Some(GVariant::Dict(entries));
                            }
                        }
                        b'}' => {
                            self.pos += 1;
                            return Some(GVariant::Dict(entries));
                        }
                        _ => return None,
                    }
                }
                // Standalone GVariant dict-entry `{k, v}`
                b',' => {
                    self.pos += 1;
                    let val = self.parse_value(depth)?;
                    entries.push((key, val));
                    self.skip_ws();
                    if self.peek() == Some(b'}') {
                        self.pos += 1;
                        return Some(GVariant::Dict(entries));
                    }
                    return None;
                }
                _ => return None,
            }
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        let quote = self.peek()?;
        if quote != b'\'' && quote != b'"' {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        let mut chars = self.input[self.pos..].chars();
        while let Some(ch) = chars.next() {
            self.pos += ch.len_utf8();
            if ch == quote as char {
                return Some(out);
            }
            if ch == '\\' {
                let esc = chars.next()?;
                self.pos += esc.len_utf8();
                match esc {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '\\' => out.push('\\'),
                    '\'' => out.push('\''),
                    '"' => out.push('"'),
                    other => out.push(other),
                }
            } else {
                out.push(ch);
            }
        }
        None
    }

    fn parse_number(&mut self) -> Option<f64> {
        let start = self.pos;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        if self.input[self.pos..].starts_with("inf") {
            self.pos += 3;
            return Some(if self.bytes[start] == b'-' {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            });
        }
        if self.input[self.pos..].starts_with("0x") || self.input[self.pos..].starts_with("0X") {
            let neg = self.bytes[start] == b'-';
            self.pos += 2;
            let hex_start = self.pos;
            while self.peek().is_some_and(|b| b.is_ascii_hexdigit()) {
                self.pos += 1;
            }
            if self.pos == hex_start {
                return None;
            }
            let val = u64::from_str_radix(&self.input[hex_start..self.pos], 16).ok()? as f64;
            return Some(if neg { -val } else { val });
        }
        let mut saw_digit = false;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            saw_digit = true;
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                saw_digit = true;
                self.pos += 1;
            }
        }
        if !saw_digit {
            return None;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return None;
            }
        }
        self.input[start..self.pos].parse::<f64>().ok()
    }

    fn parse_keyword_or_typed(&mut self, depth: usize) -> Option<GVariant> {
        // GVariant bytestring literal `b'...'` or `b"..."`
        if self.peek() == Some(b'b')
            && matches!(self.bytes.get(self.pos + 1), Some(b'\'' | b'"'))
        {
            self.pos += 1;
            return self.parse_string().map(GVariant::Str);
        }
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            self.pos += 1;
        }
        let word = &self.input[start..self.pos];
        match word {
            "true" => Some(GVariant::Bool(true)),
            "false" => Some(GVariant::Bool(false)),
            "nothing" => Some(GVariant::Null),
            "inf" => Some(GVariant::Num(f64::INFINITY)),
            "nan" => Some(GVariant::Num(f64::NAN)),
            "just" | "uint32" | "int32" | "uint16" | "int16" | "uint64" | "int64" | "byte"
            | "double" | "boolean" | "string" | "objectpath" | "signature" | "handle" => {
                self.parse_value(depth)
            }
            _ => None,
        }
    }
}

pub(crate) fn parse_gvariant(raw: &str) -> Option<GVariant> {
    GVariantParser::new(raw).parse_value(MAX_GVARIANT_DEPTH)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_uri_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn decode_file_uri(uri: &str) -> Option<String> {
    let trimmed = uri.trim();
    let raw_path = trimmed
        .strip_prefix("file://localhost")
        .or_else(|| trimmed.strip_prefix("file://"))?;
    if raw_path.is_empty() {
        return None;
    }
    Some(percent_decode_uri_path(raw_path))
}

/// Extracts and percent-decodes the local filesystem path from an `xdg-desktop-portal`
/// `org.freedesktop.portal.Request.Response` line emitted by `gdbus monitor`.
///
/// Returns `None` for non-`Response` lines, non-zero portal response codes (cancelled/error),
/// missing `'uri'` entries, or non-`file://` URIs.
pub fn parse_portal_screenshot_uri(line: &str) -> Option<String> {
    let (_, after_resp) = line.split_once("Response")?;
    let tuple_start = after_resp.find('(')?;
    let payload = parse_gvariant(&after_resp[tuple_start..])?;
    let top = payload.as_tuple()?;
    if top.len() < 2 {
        return None;
    }
    // Portal Response status: 0 = Success, 1 = Cancelled, 2 = Other failure.
    if top[0].as_u32()? != 0 {
        return None;
    }
    let uri = top[1].dict_get("uri")?.as_str()?;
    decode_file_uri(uri)
}

// ============================================================================
// PURE-RUST D-BUS WIRE PROTOCOL V1 CLIENT (XDG-DESKTOP-PORTAL SCREENSHOT)
// ============================================================================

#[cfg(any(unix, test))]
pub const MSG_TYPE_METHOD_CALL: u8 = 1;
#[cfg(any(unix, test))]
pub const MSG_TYPE_METHOD_RETURN: u8 = 2;
#[cfg(any(unix, test))]
pub const MSG_TYPE_ERROR: u8 = 3;
#[cfg(any(unix, test))]
pub const MSG_TYPE_SIGNAL: u8 = 4;

#[cfg(any(unix, test))]
const HEADER_FIELD_PATH: u8 = 1;
#[cfg(any(unix, test))]
const HEADER_FIELD_INTERFACE: u8 = 2;
#[cfg(any(unix, test))]
const HEADER_FIELD_MEMBER: u8 = 3;
#[cfg(any(unix, test))]
const HEADER_FIELD_ERROR_NAME: u8 = 4;
#[cfg(any(unix, test))]
const HEADER_FIELD_REPLY_SERIAL: u8 = 5;
#[cfg(any(unix, test))]
const HEADER_FIELD_DESTINATION: u8 = 6;
#[cfg(any(unix, test))]
const HEADER_FIELD_SIGNATURE: u8 = 8;

/// Upper bound (1 MiB) on a single D-Bus message header+body to prevent unbounded allocation.
#[cfg(any(unix, test))]
pub const MAX_DBUS_MESSAGE_BYTES: usize = 1024 * 1024;

#[cfg(any(target_os = "linux", test))]
pub(super) mod logind;
#[cfg(any(unix, test))]
const MAX_VARIANT_DEPTH: usize = 32;
#[cfg(unix)]
const MAX_SASL_LINE_BYTES: usize = 512;

#[cfg(any(unix, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endian {
    Little,
    Big,
}

#[cfg(any(unix, test))]
impl Endian {
    pub fn from_byte(b: u8) -> Result<Self, String> {
        match b {
            b'l' => Ok(Self::Little),
            b'B' => Ok(Self::Big),
            other => Err(format!("invalid D-Bus endianness flag 0x{other:02x}")),
        }
    }

    fn u32_from_bytes(self, bytes: [u8; 4]) -> u32 {
        match self {
            Self::Little => u32::from_le_bytes(bytes),
            Self::Big => u32::from_be_bytes(bytes),
        }
    }
}

#[cfg(any(unix, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbusMessage {
    pub endian: Endian,
    pub msg_type: u8,
    pub serial: u32,
    pub reply_serial: Option<u32>,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub error_name: Option<String>,
    pub signature: Option<String>,
    pub body: Vec<u8>,
}

/// Parses a D-Bus address list (`DBUS_SESSION_BUS_ADDRESS`) and returns the first filesystem
/// Unix socket path (`unix:path=...`), ignoring `abstract=`, `tcp:`, etc.
#[cfg(any(unix, test))]
pub fn parse_dbus_unix_socket_path(address: &str) -> Option<PathBuf> {
    for entry in address.split(';') {
        let trimmed = entry.trim();
        let Some((transport, params)) = trimmed.split_once(':') else {
            continue;
        };
        if transport != "unix" {
            continue;
        }
        for kv in params.split(',') {
            if let Some((key, raw_val)) = kv.split_once('=')
                && key == "path"
            {
                let decoded = percent_decode_uri_path(raw_val);
                if !decoded.is_empty() {
                    return Some(PathBuf::from(decoded));
                }
            }
        }
    }
    None
}

/// Encodes the D-Bus SASL `EXTERNAL` authentication command for `uid`:
/// `\0AUTH EXTERNAL <hex(ascii_decimal_uid)>\r\n`.
#[cfg(any(unix, test))]
pub fn encode_dbus_external_auth(uid: u32) -> Vec<u8> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let uid_ascii = uid.to_string();
    let mut out = Vec::with_capacity(1 + "AUTH EXTERNAL ".len() + uid_ascii.len() * 2 + 2);
    out.push(0);
    out.extend_from_slice(b"AUTH EXTERNAL ");
    for b in uid_ascii.bytes() {
        out.push(HEX[(b >> 4) as usize]);
        out.push(HEX[(b & 0x0f) as usize]);
    }
    out.extend_from_slice(b"\r\n");
    out
}

#[cfg(unix)]
fn current_unix_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;

    if let Ok(status) = std::fs::read_to_string("/proc/self/status")
        && let Some(uid) = super::parse_effective_uid_from_proc_status(&status)
    {
        return Some(uid);
    }
    std::fs::metadata("/proc/self").ok().map(|m| m.uid())
}

/// Resolves the active session D-Bus Unix domain socket path on Unix hosts.
#[cfg(unix)]
pub fn resolve_dbus_session_socket_path() -> Option<PathBuf> {
    if let Some(addr) = crate::namespaces::non_empty_env("DBUS_SESSION_BUS_ADDRESS")
        && let Some(path) = parse_dbus_unix_socket_path(&addr)
        && path.exists()
    {
        return Some(path);
    }

    let child_env = super::display_child_env();
    if let Some((_, addr)) = child_env
        .iter()
        .find(|(k, _)| *k == "DBUS_SESSION_BUS_ADDRESS")
        && let Some(path) = parse_dbus_unix_socket_path(addr)
        && path.exists()
    {
        return Some(path);
    }

    let runtime_dir = crate::namespaces::non_empty_env("XDG_RUNTIME_DIR").or_else(|| {
        child_env
            .iter()
            .find(|(k, _)| *k == "XDG_RUNTIME_DIR")
            .map(|(_, v)| v.clone())
    });
    if let Some(rt) = runtime_dir {
        let candidate = PathBuf::from(rt).join("bus");
        if candidate.exists() {
            return Some(candidate);
        }
    }

    if let Some(uid) = current_unix_uid() {
        let candidate = PathBuf::from(format!("/run/user/{uid}/bus"));
        if candidate.exists() {
            return Some(candidate);
        }
    }

    if let Some(addr) = super::discover_desktop_proc_environ().dbus_session_bus_address
        && let Some(path) = parse_dbus_unix_socket_path(&addr)
        && path.exists()
    {
        return Some(path);
    }

    super::find_tmp_dbus_socket()
}

/// Non-Unix stub so `s2-adapter-linux` compiles cleanly on Windows/non-Unix targets.
#[cfg(not(unix))]
pub fn resolve_dbus_session_socket_path() -> Option<PathBuf> {
    None
}

#[cfg(any(unix, test))]
fn checked_align_up(offset: usize, align: usize) -> Option<usize> {
    let rem = offset % align;
    if rem == 0 {
        Some(offset)
    } else {
        offset.checked_add(align - rem)
    }
}

#[cfg(any(unix, test))]
fn pad_to(buf: &mut Vec<u8>, align: usize) {
    let rem = buf.len() % align;
    if rem != 0 {
        buf.resize(buf.len() + (align - rem), 0);
    }
}

#[cfg(any(unix, test))]
fn push_dbus_string(buf: &mut Vec<u8>, value: &str) {
    pad_to(buf, 4);
    buf.extend_from_slice(&(value.len() as u32).to_le_bytes());
    buf.extend_from_slice(value.as_bytes());
    buf.push(0);
}

#[cfg(any(unix, test))]
fn push_header_field(buf: &mut Vec<u8>, code: u8, sig_char: u8, value: &str) {
    // Each `(y, v)` header field struct is aligned to an 8-byte boundary.
    pad_to(buf, 8);
    buf.push(code);
    buf.push(1);
    buf.push(sig_char);
    buf.push(0);
    if sig_char == b'g' {
        buf.push(value.len() as u8);
        buf.extend_from_slice(value.as_bytes());
        buf.push(0);
    } else {
        push_dbus_string(buf, value);
    }
}

/// Builds a little-endian D-Bus wire protocol v1 `METHOD_CALL` frame.
#[cfg(any(unix, test))]
pub fn build_dbus_method_call(
    serial: u32,
    dest: &str,
    path: &str,
    interface: &str,
    member: &str,
    signature: Option<&str>,
    body: &[u8],
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(128 + body.len());
    buf.push(b'l');
    buf.push(MSG_TYPE_METHOD_CALL);
    buf.push(0); // flags
    buf.push(1); // major protocol version
    buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
    buf.extend_from_slice(&serial.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // placeholder for header fields byte length

    let fields_start = buf.len();
    push_header_field(&mut buf, HEADER_FIELD_PATH, b'o', path);
    push_header_field(&mut buf, HEADER_FIELD_INTERFACE, b's', interface);
    push_header_field(&mut buf, HEADER_FIELD_MEMBER, b's', member);
    push_header_field(&mut buf, HEADER_FIELD_DESTINATION, b's', dest);
    if let Some(sig) = signature
        && !sig.is_empty()
    {
        push_header_field(&mut buf, HEADER_FIELD_SIGNATURE, b'g', sig);
    }

    let fields_len = (buf.len() - fields_start) as u32;
    buf[12..16].copy_from_slice(&fields_len.to_le_bytes());
    pad_to(&mut buf, 8);
    buf.extend_from_slice(body);
    buf
}

#[cfg(any(unix, test))]
pub fn build_dbus_hello_call(serial: u32) -> Vec<u8> {
    build_dbus_method_call(
        serial,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "Hello",
        None,
        &[],
    )
}

#[cfg(any(unix, test))]
pub fn build_dbus_add_match_call(serial: u32, rule: &str) -> Vec<u8> {
    let mut body = Vec::with_capacity(rule.len() + 5);
    push_dbus_string(&mut body, rule);
    build_dbus_method_call(
        serial,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "AddMatch",
        Some("s"),
        &body,
    )
}

/// Builds an `org.freedesktop.portal.Screenshot.Screenshot` call (`sa{sv}`) with
/// `interactive = false` and `handle_token`.
#[cfg(any(unix, test))]
pub fn build_portal_screenshot_call(serial: u32, handle_token: &str) -> Vec<u8> {
    let mut body = Vec::with_capacity(96 + handle_token.len());
    // parent_window: ""
    push_dbus_string(&mut body, "");
    // options: a{sv}
    pad_to(&mut body, 4);
    let array_len_pos = body.len();
    body.extend_from_slice(&0u32.to_le_bytes());
    // Dict entry `{sv}` elements are 8-byte aligned even before the first element.
    pad_to(&mut body, 8);
    let array_start = body.len();

    // Entry 1: "interactive": variant(bool, false)
    pad_to(&mut body, 8);
    push_dbus_string(&mut body, "interactive");
    body.extend_from_slice(&[1, b'b', 0]);
    pad_to(&mut body, 4);
    body.extend_from_slice(&0u32.to_le_bytes());

    // Entry 2: "handle_token": variant(string, handle_token)
    pad_to(&mut body, 8);
    push_dbus_string(&mut body, "handle_token");
    body.extend_from_slice(&[1, b's', 0]);
    push_dbus_string(&mut body, handle_token);

    let array_len = (body.len() - array_start) as u32;
    body[array_len_pos..array_len_pos + 4].copy_from_slice(&array_len.to_le_bytes());

    build_dbus_method_call(
        serial,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Screenshot",
        "Screenshot",
        Some("sa{sv}"),
        &body,
    )
}

#[cfg(any(unix, test))]
fn align_pos(limit: usize, pos: &mut usize, align: usize) -> Result<(), String> {
    let aligned =
        checked_align_up(*pos, align).ok_or_else(|| "D-Bus offset overflow".to_owned())?;
    if aligned > limit {
        return Err("unexpected EOF while aligning D-Bus value".into());
    }
    *pos = aligned;
    Ok(())
}

#[cfg(any(unix, test))]
fn read_u32(buf: &[u8], pos: &mut usize, endian: Endian) -> Result<u32, String> {
    align_pos(buf.len(), pos, 4)?;
    let end = pos
        .checked_add(4)
        .ok_or_else(|| "D-Bus offset overflow".to_owned())?;
    let slice = buf
        .get(*pos..end)
        .ok_or_else(|| "unexpected EOF reading D-Bus uint32".to_owned())?;
    *pos = end;
    Ok(endian.u32_from_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(any(unix, test))]
fn read_string(buf: &[u8], pos: &mut usize, endian: Endian) -> Result<String, String> {
    let len = read_u32(buf, pos, endian)? as usize;
    let str_end = pos
        .checked_add(len)
        .ok_or_else(|| "D-Bus string length overflow".to_owned())?;
    let nul_end = str_end
        .checked_add(1)
        .ok_or_else(|| "D-Bus string length overflow".to_owned())?;
    let raw = buf
        .get(*pos..str_end)
        .ok_or_else(|| "unexpected EOF reading D-Bus string".to_owned())?;
    if buf.get(str_end) != Some(&0) {
        return Err("D-Bus string missing trailing NUL byte".into());
    }
    *pos = nul_end;
    std::str::from_utf8(raw)
        .map(str::to_owned)
        .map_err(|_| "non-UTF-8 D-Bus string".to_owned())
}

#[cfg(any(unix, test))]
fn read_signature(buf: &[u8], pos: &mut usize) -> Result<String, String> {
    let len = *buf
        .get(*pos)
        .ok_or_else(|| "unexpected EOF reading D-Bus signature length".to_owned())?
        as usize;
    let sig_start = *pos + 1;
    let sig_end = sig_start + len;
    let raw = buf
        .get(sig_start..sig_end)
        .ok_or_else(|| "unexpected EOF reading D-Bus signature".to_owned())?;
    if buf.get(sig_end) != Some(&0) {
        return Err("D-Bus signature missing trailing NUL byte".into());
    }
    *pos = sig_end + 1;
    std::str::from_utf8(raw)
        .map(str::to_owned)
        .map_err(|_| "non-UTF-8 D-Bus signature".to_owned())
}

#[cfg(any(unix, test))]
fn type_alignment(sig: &str) -> Result<usize, String> {
    match sig.as_bytes().first().copied() {
        Some(b'y' | b'g' | b'v') => Ok(1),
        Some(b'n' | b'q') => Ok(2),
        Some(b'b' | b'i' | b'u' | b'h' | b's' | b'o' | b'a') => Ok(4),
        Some(b'x' | b't' | b'd' | b'(' | b'{') => Ok(8),
        _ => Err(format!("unsupported D-Bus signature `{sig}`")),
    }
}

#[cfg(any(unix, test))]
fn split_single_complete_type(sig: &str) -> Result<(&str, &str), String> {
    let bytes = sig.as_bytes();
    let first = *bytes
        .first()
        .ok_or_else(|| "empty D-Bus type signature".to_owned())?;
    match first {
        b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b'h' | b's' | b'o'
        | b'g' | b'v' => Ok((&sig[..1], &sig[1..])),
        b'a' => {
            let (elem, rest) = split_single_complete_type(&sig[1..])?;
            Ok((&sig[..1 + elem.len()], rest))
        }
        b'(' | b'{' => {
            let close = if first == b'(' { b')' } else { b'}' };
            let mut depth = 0usize;
            for (idx, &b) in bytes.iter().enumerate() {
                if b == first {
                    depth += 1;
                } else if b == close {
                    depth -= 1;
                    if depth == 0 {
                        return Ok((&sig[..=idx], &sig[idx + 1..]));
                    }
                }
            }
            Err(format!("unterminated D-Bus container signature `{sig}`"))
        }
        other => Err(format!(
            "invalid D-Bus type code '{}'",
            char::from(other)
        )),
    }
}

#[cfg(any(unix, test))]
fn skip_dbus_value(
    buf: &[u8],
    pos: &mut usize,
    sig: &str,
    endian: Endian,
    depth: usize,
) -> Result<(), String> {
    if depth > MAX_VARIANT_DEPTH {
        return Err("D-Bus variant nesting depth exceeded".into());
    }
    let (ty, rest) = split_single_complete_type(sig)?;
    if !rest.is_empty() {
        return Err(format!("expected single D-Bus complete type, got `{sig}`"));
    }
    let align = type_alignment(ty)?;
    align_pos(buf.len(), pos, align)?;
    match ty.as_bytes()[0] {
        b'y' => {
            let end = pos
                .checked_add(1)
                .ok_or_else(|| "D-Bus offset overflow".to_owned())?;
            if end > buf.len() {
                return Err("unexpected EOF skipping D-Bus byte".into());
            }
            *pos = end;
            Ok(())
        }
        b'n' | b'q' => {
            let end = pos
                .checked_add(2)
                .ok_or_else(|| "D-Bus offset overflow".to_owned())?;
            if end > buf.len() {
                return Err("unexpected EOF skipping D-Bus 16-bit int".into());
            }
            *pos = end;
            Ok(())
        }
        b'b' | b'i' | b'u' | b'h' => {
            let end = pos
                .checked_add(4)
                .ok_or_else(|| "D-Bus offset overflow".to_owned())?;
            if end > buf.len() {
                return Err("unexpected EOF skipping D-Bus 32-bit value".into());
            }
            *pos = end;
            Ok(())
        }
        b'x' | b't' | b'd' => {
            let end = pos
                .checked_add(8)
                .ok_or_else(|| "D-Bus offset overflow".to_owned())?;
            if end > buf.len() {
                return Err("unexpected EOF skipping D-Bus 64-bit value".into());
            }
            *pos = end;
            Ok(())
        }
        b's' | b'o' => {
            let _ = read_string(buf, pos, endian)?;
            Ok(())
        }
        b'g' => {
            let _ = read_signature(buf, pos)?;
            Ok(())
        }
        b'v' => {
            let inner_sig = read_signature(buf, pos)?;
            skip_dbus_value(buf, pos, &inner_sig, endian, depth + 1)
        }
        b'a' => {
            let array_len = read_u32(buf, pos, endian)? as usize;
            let elem_align = type_alignment(&ty[1..])?;
            align_pos(buf.len(), pos, elem_align)?;
            let end = pos
                .checked_add(array_len)
                .ok_or_else(|| "D-Bus array length overflow".to_owned())?;
            if end > buf.len() {
                return Err("unexpected EOF skipping D-Bus array".into());
            }
            *pos = end;
            Ok(())
        }
        b'(' | b'{' => {
            let mut inner = &ty[1..ty.len() - 1];
            while !inner.is_empty() {
                let (field_ty, next) = split_single_complete_type(inner)?;
                skip_dbus_value(buf, pos, field_ty, endian, depth + 1)?;
                inner = next;
            }
            Ok(())
        }
        _ => Err(format!("unsupported D-Bus type `{ty}`")),
    }
}

/// Parses a complete D-Bus wire protocol v1 message buffer (supports both `'l'` and `'B'`).
#[cfg(any(unix, test))]
pub fn parse_dbus_message(raw: &[u8]) -> Result<DbusMessage, String> {
    if raw.len() < 16 {
        return Err("truncated D-Bus message header (< 16 bytes)".into());
    }
    let endian = Endian::from_byte(raw[0])?;
    let msg_type = raw[1];
    let version = raw[3];
    if version != 1 {
        return Err(format!("unsupported D-Bus protocol version {version}"));
    }
    let body_len = endian.u32_from_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
    let serial = endian.u32_from_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let fields_len = endian.u32_from_bytes([raw[12], raw[13], raw[14], raw[15]]) as usize;

    let fields_end = 16usize
        .checked_add(fields_len)
        .ok_or_else(|| "D-Bus header fields length overflow".to_owned())?;
    let header_end = checked_align_up(fields_end, 8)
        .ok_or_else(|| "D-Bus header alignment overflow".to_owned())?;
    let total_len = header_end
        .checked_add(body_len)
        .ok_or_else(|| "D-Bus message size overflow".to_owned())?;
    if total_len > MAX_DBUS_MESSAGE_BYTES {
        return Err(format!(
            "D-Bus message size {total_len} exceeds {MAX_DBUS_MESSAGE_BYTES} byte limit"
        ));
    }
    if raw.len() < total_len {
        return Err(format!(
            "truncated D-Bus message: expected {total_len} bytes, got {}",
            raw.len()
        ));
    }

    let mut reply_serial = None;
    let mut path = None;
    let mut interface = None;
    let mut member = None;
    let mut error_name = None;
    let mut signature = None;

    let fields_slice = &raw[..fields_end];
    let mut pos = 16usize;
    while pos < fields_end {
        align_pos(fields_end, &mut pos, 8)?;
        if pos >= fields_end {
            break;
        }
        let code = fields_slice[pos];
        pos += 1;
        let sig = read_signature(fields_slice, &mut pos)?;
        match (code, sig.as_str()) {
            (HEADER_FIELD_PATH, "o") => {
                path = Some(read_string(fields_slice, &mut pos, endian)?);
            }
            (HEADER_FIELD_INTERFACE, "s") => {
                interface = Some(read_string(fields_slice, &mut pos, endian)?);
            }
            (HEADER_FIELD_MEMBER, "s") => {
                member = Some(read_string(fields_slice, &mut pos, endian)?);
            }
            (HEADER_FIELD_ERROR_NAME, "s") => {
                error_name = Some(read_string(fields_slice, &mut pos, endian)?);
            }
            (HEADER_FIELD_REPLY_SERIAL, "u") => {
                reply_serial = Some(read_u32(fields_slice, &mut pos, endian)?);
            }
            (HEADER_FIELD_SIGNATURE, "g") => {
                signature = Some(read_signature(fields_slice, &mut pos)?);
            }
            _ => {
                skip_dbus_value(fields_slice, &mut pos, &sig, endian, 0)?;
            }
        }
    }

    Ok(DbusMessage {
        endian,
        msg_type,
        serial,
        reply_serial,
        path,
        interface,
        member,
        error_name,
        signature,
        body: raw[header_end..total_len].to_vec(),
    })
}

/// Reads one bounded D-Bus wire protocol v1 message from `reader` (max 1 MiB).
#[cfg(any(unix, test))]
pub fn read_dbus_message<R: Read>(reader: &mut R) -> Result<DbusMessage, String> {
    let mut fixed = [0u8; 16];
    reader
        .read_exact(&mut fixed)
        .map_err(|e| format!("failed reading D-Bus message header: {e}"))?;

    let endian = Endian::from_byte(fixed[0])?;
    if fixed[3] != 1 {
        return Err(format!("unsupported D-Bus protocol version {}", fixed[3]));
    }
    let body_len = endian.u32_from_bytes([fixed[4], fixed[5], fixed[6], fixed[7]]) as usize;
    let fields_len = endian.u32_from_bytes([fixed[12], fixed[13], fixed[14], fixed[15]]) as usize;
    let fields_end = 16usize
        .checked_add(fields_len)
        .ok_or_else(|| "D-Bus header fields length overflow".to_owned())?;
    let header_end = checked_align_up(fields_end, 8)
        .ok_or_else(|| "D-Bus header alignment overflow".to_owned())?;
    let total_len = header_end
        .checked_add(body_len)
        .ok_or_else(|| "D-Bus message size overflow".to_owned())?;
    if total_len > MAX_DBUS_MESSAGE_BYTES {
        return Err(format!(
            "D-Bus message size {total_len} exceeds {MAX_DBUS_MESSAGE_BYTES} byte limit"
        ));
    }

    let mut raw = vec![0u8; total_len];
    raw[..16].copy_from_slice(&fixed);
    if total_len > 16 {
        reader
            .read_exact(&mut raw[16..])
            .map_err(|e| format!("failed reading D-Bus message payload: {e}"))?;
    }
    parse_dbus_message(&raw)
}

/// Parses a single D-Bus object path (`o`) from a `METHOD_RETURN` body.
#[cfg(any(unix, test))]
pub fn parse_object_path_body(body: &[u8], endian: Endian) -> Result<String, String> {
    let mut pos = 0usize;
    let path = read_string(body, &mut pos, endian)?;
    if path.is_empty() {
        return Err("empty D-Bus object path in portal reply".into());
    }
    Ok(path)
}

/// Formats a descriptive message for a D-Bus `ERROR` reply.
#[cfg(any(unix, test))]
pub fn format_dbus_error(msg: &DbusMessage) -> String {
    let name = msg
        .error_name
        .as_deref()
        .unwrap_or("org.freedesktop.DBus.Error.Failed");
    if msg.signature.as_deref().is_some_and(|s| s.starts_with('s')) {
        let mut pos = 0usize;
        if let Ok(detail) = read_string(&msg.body, &mut pos, msg.endian)
            && !detail.trim().is_empty()
        {
            return format!("{name}: {}", detail.trim());
        }
    }
    name.to_owned()
}

/// Parses an `org.freedesktop.portal.Request.Response` signal body (`ua{sv}`) and
/// returns the percent-decoded local filesystem path from the `"uri"` variant entry.
#[cfg(any(unix, test))]
pub fn parse_portal_response_body(body: &[u8], endian: Endian) -> Result<String, String> {
    let mut pos = 0usize;
    let response_code = read_u32(body, &mut pos, endian)?;
    if response_code != 0 {
        return Err(format!(
            "xdg-desktop-portal screenshot cancelled/denied (code {response_code})"
        ));
    }

    let array_len = read_u32(body, &mut pos, endian)? as usize;
    align_pos(body.len(), &mut pos, 8)?;
    let array_end = pos
        .checked_add(array_len)
        .ok_or_else(|| "D-Bus dict array length overflow".to_owned())?;
    if array_end > body.len() {
        return Err("truncated D-Bus dict array in portal Response".into());
    }

    let dict_slice = &body[..array_end];
    let mut uri_value: Option<String> = None;
    while pos < array_end {
        align_pos(array_end, &mut pos, 8)?;
        if pos >= array_end {
            break;
        }
        let key = read_string(dict_slice, &mut pos, endian)?;
        let sig = read_signature(dict_slice, &mut pos)?;
        if key == "uri" && sig == "s" {
            uri_value = Some(read_string(dict_slice, &mut pos, endian)?);
        } else {
            skip_dbus_value(dict_slice, &mut pos, &sig, endian, 0)?;
        }
    }

    let uri = uri_value
        .ok_or_else(|| "xdg-desktop-portal Response missing string `uri` entry".to_owned())?;
    decode_file_uri(&uri)
        .ok_or_else(|| format!("xdg-desktop-portal returned non-file URI `{uri}`"))
}

#[cfg(unix)]
fn read_sasl_line(stream: &mut std::os::unix::net::UnixStream) -> Result<String, String> {
    let mut line = Vec::with_capacity(64);
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => {
                return Err("unexpected EOF during D-Bus SASL handshake".into());
            }
            Ok(_) => {
                line.push(byte[0]);
                if byte[0] == b'\n' {
                    break;
                }
                if line.len() >= MAX_SASL_LINE_BYTES {
                    return Err("D-Bus SASL response line exceeded 512 byte limit".into());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("D-Bus SASL read failed: {e}")),
        }
    }
    String::from_utf8(line).map_err(|_| "non-UTF-8 D-Bus SASL response".to_owned())
}

#[cfg(unix)]
fn read_next_with_deadline(
    stream: &mut std::os::unix::net::UnixStream,
    deadline: std::time::Instant,
    context: &str,
) -> Result<DbusMessage, S2Error> {
    let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
        return Err(S2Error::Adapter(format!("timed out {context}")));
    };
    if remaining.is_zero() {
        return Err(S2Error::Adapter(format!("timed out {context}")));
    }
    stream
        .set_read_timeout(Some(remaining))
        .map_err(|e| S2Error::Adapter(format!("failed to set D-Bus read timeout: {e}")))?;
    read_dbus_message(stream).map_err(|e| {
        if std::time::Instant::now() >= deadline {
            S2Error::Adapter(format!("timed out {context}"))
        } else {
            S2Error::Adapter(e)
        }
    })
}

/// Executes the single-connection `Hello` -> `AddMatch` -> `Screenshot.Screenshot` ->
/// `Request.Response` flow over the session D-Bus Unix socket.
#[cfg(unix)]
pub fn request_portal_screenshot_path(
    handle_token: &str,
    timeout: Duration,
) -> Result<String, S2Error> {
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::time::Instant;

    let sock_path = resolve_dbus_session_socket_path().ok_or_else(|| {
        S2Error::Adapter(
            "unable to locate D-Bus session bus socket (DBUS_SESSION_BUS_ADDRESS / XDG_RUNTIME_DIR/bus)"
                .into(),
        )
    })?;
    let uid = current_unix_uid().ok_or_else(|| {
        S2Error::Adapter("unable to determine effective UID for D-Bus SASL EXTERNAL auth".into())
    })?;

    let mut stream = UnixStream::connect(&sock_path).map_err(|e| {
        S2Error::Adapter(format!(
            "failed to connect to D-Bus session bus `{}`: {e}",
            sock_path.display()
        ))
    })?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| S2Error::Adapter(format!("failed to set D-Bus read timeout: {e}")))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| S2Error::Adapter(format!("failed to set D-Bus write timeout: {e}")))?;

    // 1. D-Bus SASL EXTERNAL handshake
    let auth_cmd = encode_dbus_external_auth(uid);
    stream
        .write_all(&auth_cmd)
        .and_then(|()| stream.flush())
        .map_err(|e| S2Error::Adapter(format!("D-Bus SASL EXTERNAL write failed: {e}")))?;
    let auth_reply = read_sasl_line(&mut stream).map_err(S2Error::Adapter)?;
    if !auth_reply.starts_with("OK ") {
        return Err(S2Error::Adapter(format!(
            "D-Bus SASL EXTERNAL auth rejected: {}",
            auth_reply.trim()
        )));
    }
    stream
        .write_all(b"BEGIN\r\n")
        .and_then(|()| stream.flush())
        .map_err(|e| S2Error::Adapter(format!("D-Bus SASL BEGIN write failed: {e}")))?;

    let deadline = Instant::now() + timeout;

    // 2. org.freedesktop.DBus.Hello (serial 1)
    let hello = build_dbus_hello_call(1);
    stream
        .write_all(&hello)
        .and_then(|()| stream.flush())
        .map_err(|e| S2Error::Adapter(format!("D-Bus Hello write failed: {e}")))?;
    loop {
        let msg = read_next_with_deadline(&mut stream, deadline, "waiting for D-Bus Hello reply")?;
        if msg.reply_serial == Some(1) {
            match msg.msg_type {
                MSG_TYPE_METHOD_RETURN => break,
                MSG_TYPE_ERROR => {
                    return Err(S2Error::Adapter(format!(
                        "D-Bus Hello failed: {}",
                        format_dbus_error(&msg)
                    )));
                }
                _ => {}
            }
        }
    }

    // 3. org.freedesktop.DBus.AddMatch (serial 2) so both dbus-broker and dbus-daemon deliver Response
    let add_match = build_dbus_add_match_call(
        2,
        "type='signal',interface='org.freedesktop.portal.Request',member='Response'",
    );
    stream
        .write_all(&add_match)
        .and_then(|()| stream.flush())
        .map_err(|e| S2Error::Adapter(format!("D-Bus AddMatch write failed: {e}")))?;
    loop {
        let msg =
            read_next_with_deadline(&mut stream, deadline, "waiting for D-Bus AddMatch reply")?;
        if msg.reply_serial == Some(2) {
            match msg.msg_type {
                MSG_TYPE_METHOD_RETURN => break,
                MSG_TYPE_ERROR => {
                    return Err(S2Error::Adapter(format!(
                        "D-Bus AddMatch failed: {}",
                        format_dbus_error(&msg)
                    )));
                }
                _ => {}
            }
        }
    }

    // 4. org.freedesktop.portal.Screenshot.Screenshot (serial 3)
    let screenshot_call = build_portal_screenshot_call(3, handle_token);
    stream
        .write_all(&screenshot_call)
        .and_then(|()| stream.flush())
        .map_err(|e| {
            S2Error::Adapter(format!("D-Bus Screenshot.Screenshot write failed: {e}"))
        })?;

    // 5. Await METHOD_RETURN (request object path) and unicast Request.Response signal
    let mut request_path: Option<String> = None;
    let token_suffix = format!("/{handle_token}");
    loop {
        let msg = read_next_with_deadline(
            &mut stream,
            deadline,
            &format!(
                "after {}s waiting for `org.freedesktop.portal.Screenshot` Response signal",
                timeout.as_secs()
            ),
        )?;

        if msg.reply_serial == Some(3) {
            match msg.msg_type {
                MSG_TYPE_METHOD_RETURN => {
                    let req_path =
                        parse_object_path_body(&msg.body, msg.endian).map_err(S2Error::Adapter)?;
                    request_path = Some(req_path);
                }
                MSG_TYPE_ERROR => {
                    return Err(S2Error::Adapter(format!(
                        "`org.freedesktop.portal.Screenshot.Screenshot` failed: {}",
                        format_dbus_error(&msg)
                    )));
                }
                _ => {}
            }
            continue;
        }

        if msg.msg_type == MSG_TYPE_SIGNAL
            && msg.interface.as_deref() == Some("org.freedesktop.portal.Request")
            && msg.member.as_deref() == Some("Response")
        {
            let matches = match request_path.as_deref() {
                Some(expected) => msg.path.as_deref() == Some(expected),
                None => msg
                    .path
                    .as_deref()
                    .is_some_and(|p| p.ends_with(&token_suffix)),
            };
            if matches {
                return parse_portal_response_body(&msg.body, msg.endian)
                    .map_err(S2Error::Adapter);
            }
        }
    }
}

#[cfg(not(unix))]
pub fn request_portal_screenshot_path(
    _handle_token: &str,
    _timeout: Duration,
) -> Result<String, S2Error> {
    Err(S2Error::Adapter(
        "xdg-desktop-portal D-Bus capture requires a Unix platform".into(),
    ))
}

/// Captures a desktop screenshot via `xdg-desktop-portal` over the pure-Rust D-Bus v1 Unix socket
/// client, decodes it, optionally crops to `monitor`, and immediately deletes the portal's saved file.
pub fn capture_via_xdg_portal(
    host: &str,
    monitors: &[DisplayMonitorRecord],
    monitor: Option<&DisplayMonitorRecord>,
) -> Result<(u32, u32, Vec<u8>), S2Error> {
    static PORTAL_TOKEN_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = PORTAL_TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let handle_token = format!("s2_{pid}_{seq}");

    let file_path = request_portal_screenshot_path(&handle_token, PORTAL_RESPONSE_TIMEOUT)?;

    // Immediately remove the portal's saved screenshot file on scope exit so S² never
    // litters `~/Pictures/Screenshot-*.png`.
    let _cleanup = RemoveFileOnDrop {
        path: PathBuf::from(&file_path),
    };

    let media_probe = crate::media::probe_linux_media();
    let decoded = crate::media::decode_image_file_with_probe(media_probe, host, &file_path)?;
    Ok(maybe_crop_to_monitor(
        (decoded.width, decoded.height, decoded.rgb),
        monitors,
        monitor,
    ))
}

// ============================================================================
// UNIT TESTS (PURE RUST — RUNS ON BOTH WINDOWS & LINUX)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_portal_screenshot_uri_extracts_and_decodes_file_uri() {
        // Plain path without percent-encoding
        let plain = "/org/freedesktop/portal/desktop/request/1_245/s2_9001_0: org.freedesktop.portal.Request.Response (uint32 0, {'uri': <'file:///home/leo/Pictures/Screenshot.png'>})";
        assert_eq!(
            parse_portal_screenshot_uri(plain).as_deref(),
            Some("/home/leo/Pictures/Screenshot.png")
        );

        // Path with `%20` spaces and UTF-8 percent-encoding
        let encoded = "/org/freedesktop/portal/desktop/request/1_245/s2_9001_1: org.freedesktop.portal.Request.Response (uint32 0, {'uri': <'file:///home/leo/Pictures/Screenshot%20from%202026-04-19%2012-34-56.png'>})";
        assert_eq!(
            parse_portal_screenshot_uri(encoded).as_deref(),
            Some("/home/leo/Pictures/Screenshot from 2026-04-19 12-34-56.png")
        );

        // Double-quoted GVariant string when filename contains an apostrophe
        let quoted = r#"/org/freedesktop/portal/desktop/request/1_245/s2_9001_2: org.freedesktop.portal.Request.Response (uint32 0, {'uri': <"file:///home/leo/Leo's%20Shots/cap.png">})"#;
        assert_eq!(
            parse_portal_screenshot_uri(quoted).as_deref(),
            Some("/home/leo/Leo's Shots/cap.png")
        );

        // Cancelled response (status != 0), missing URI, non-file URI, and unrelated monitor lines
        let cancelled = "/org/freedesktop/portal/desktop/request/1_245/s2_9001_3: org.freedesktop.portal.Request.Response (uint32 1, @a{sv} {})";
        assert_eq!(parse_portal_screenshot_uri(cancelled), None);

        let non_file = "/org/freedesktop/portal/desktop/request/1_245/s2_9001_4: org.freedesktop.portal.Request.Response (uint32 0, {'uri': <'https://example.com/a.png'>})";
        assert_eq!(parse_portal_screenshot_uri(non_file), None);

        assert_eq!(
            parse_portal_screenshot_uri(
                "Monitoring signals from all objects owned by org.freedesktop.portal.Desktop"
            ),
            None
        );
        assert_eq!(
            parse_portal_screenshot_uri(
                "The name org.freedesktop.portal.Desktop is owned by :1.52"
            ),
            None
        );
        assert_eq!(parse_portal_screenshot_uri(""), None);
    }

    #[test]
    fn parse_dbus_unix_socket_path_handles_standard_guid_percent_encoded_lists_and_ignores_others() {
        assert_eq!(
            parse_dbus_unix_socket_path("unix:path=/run/user/1000/bus"),
            Some(PathBuf::from("/run/user/1000/bus"))
        );
        assert_eq!(
            parse_dbus_unix_socket_path(
                "unix:path=/run/user/1000/bus,guid=0123456789abcdef0123456789abcdef"
            ),
            Some(PathBuf::from("/run/user/1000/bus"))
        );
        assert_eq!(
            parse_dbus_unix_socket_path("unix:guid=abc,path=/tmp/my%20session%2Fbus"),
            Some(PathBuf::from("/tmp/my session/bus"))
        );
        assert_eq!(
            parse_dbus_unix_socket_path(
                "tcp:host=127.0.0.1,port=9999;unix:abstract=/tmp/dbus-abs;unix:path=/run/user/1001/bus,guid=ff"
            ),
            Some(PathBuf::from("/run/user/1001/bus"))
        );
        assert_eq!(
            parse_dbus_unix_socket_path("unix:abstract=/tmp/dbus-abc"),
            None
        );
        assert_eq!(
            parse_dbus_unix_socket_path("tcp:host=127.0.0.1,port=1234"),
            None
        );
        assert_eq!(parse_dbus_unix_socket_path("unix:path="), None);
        assert_eq!(parse_dbus_unix_socket_path(""), None);
    }

    #[test]
    fn encode_dbus_external_auth_encodes_ascii_decimal_uid_as_hex() {
        assert_eq!(
            encode_dbus_external_auth(1000),
            b"\0AUTH EXTERNAL 31303030\r\n"
        );
        assert_eq!(encode_dbus_external_auth(0), b"\0AUTH EXTERNAL 30\r\n");
        assert_eq!(encode_dbus_external_auth(42), b"\0AUTH EXTERNAL 3432\r\n");
    }

    #[test]
    fn build_portal_screenshot_call_frames_and_aligns_wire_protocol_v1_cleanly() {
        let hello = build_dbus_hello_call(1);
        let parsed_hello = parse_dbus_message(&hello).unwrap();
        assert_eq!(parsed_hello.endian, Endian::Little);
        assert_eq!(parsed_hello.msg_type, MSG_TYPE_METHOD_CALL);
        assert_eq!(parsed_hello.serial, 1);
        assert_eq!(parsed_hello.path.as_deref(), Some("/org/freedesktop/DBus"));
        assert_eq!(
            parsed_hello.interface.as_deref(),
            Some("org.freedesktop.DBus")
        );
        assert_eq!(parsed_hello.member.as_deref(), Some("Hello"));
        assert!(parsed_hello.body.is_empty());

        let rule = "type='signal',interface='org.freedesktop.portal.Request',member='Response'";
        let add_match = build_dbus_add_match_call(2, rule);
        let parsed_match = parse_dbus_message(&add_match).unwrap();
        assert_eq!(parsed_match.serial, 2);
        assert_eq!(parsed_match.member.as_deref(), Some("AddMatch"));
        assert_eq!(parsed_match.signature.as_deref(), Some("s"));
        assert_eq!(
            parse_object_path_body(&parsed_match.body, parsed_match.endian).unwrap(),
            rule
        );

        let token = "s2_4242_7";
        let frame = build_portal_screenshot_call(3, token);
        // Header prefix sanity checks
        assert_eq!(frame[0], b'l');
        assert_eq!(frame[1], MSG_TYPE_METHOD_CALL);
        assert_eq!(frame[2], 0);
        assert_eq!(frame[3], 1);

        let fields_len = u32::from_le_bytes([frame[12], frame[13], frame[14], frame[15]]) as usize;
        let body_len = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]) as usize;
        let header_end = (16 + fields_len).next_multiple_of(8);
        assert_eq!(header_end % 8, 0);
        assert_eq!(frame.len(), header_end + body_len);

        let parsed = parse_dbus_message(&frame).unwrap();
        assert_eq!(parsed.serial, 3);
        assert_eq!(
            parsed.path.as_deref(),
            Some("/org/freedesktop/portal/desktop")
        );
        assert_eq!(
            parsed.interface.as_deref(),
            Some("org.freedesktop.portal.Screenshot")
        );
        assert_eq!(parsed.member.as_deref(), Some("Screenshot"));
        assert_eq!(parsed.signature.as_deref(), Some("sa{sv}"));

        // Verify exact body alignment: "" (5 bytes) + 3 pad + u32 array_len (4 bytes) + 4 pad (align 8)
        let body = &parsed.body;
        assert_eq!(&body[0..5], &[0, 0, 0, 0, 0]);
        assert_eq!(&body[5..8], &[0, 0, 0]);
        let dict_len = u32::from_le_bytes([body[8], body[9], body[10], body[11]]) as usize;
        assert_eq!(&body[12..16], &[0, 0, 0, 0]);
        assert_eq!(16 + dict_len, body.len());

        // Entry 1 at offset 16: "interactive" => bool(false)
        assert_eq!(
            u32::from_le_bytes([body[16], body[17], body[18], body[19]]),
            11
        );
        assert_eq!(&body[20..32], b"interactive\0");
        assert_eq!(&body[32..36], &[1, b'b', 0, 0]);
        assert_eq!(&body[36..40], &[0, 0, 0, 0]);

        // Entry 2 at offset 40 (8-byte aligned): "handle_token" => string(token)
        assert_eq!(
            u32::from_le_bytes([body[40], body[41], body[42], body[43]]),
            12
        );
        assert_eq!(&body[44..57], b"handle_token\0");
        assert_eq!(&body[57..60], &[1, b's', 0]);
        assert_eq!(
            u32::from_le_bytes([body[60], body[61], body[62], body[63]]) as usize,
            token.len()
        );
        assert_eq!(&body[64..64 + token.len()], token.as_bytes());
        assert_eq!(body[64 + token.len()], 0);
    }

    #[test]
    fn parse_dbus_message_header_and_body_handles_le_be_bluefin_response_and_errors() {
        // 1. Exact real Bluefin 44 `org.freedesktop.portal.Request.Response` payload (LE):
        let bluefin_body: &[u8] = b"\x00\x00\x00\x00@\x00\x00\x00\x03\x00\x00\x00uri\x00\x01s\x00\x00/\x00\x00\x00file:///var/home/test/Pictures/Screenshot-5.png\x00";
        assert_eq!(
            parse_portal_response_body(bluefin_body, Endian::Little).unwrap(),
            "/var/home/test/Pictures/Screenshot-5.png"
        );

        // Wrap that exact Bluefin body into a full LE D-Bus SIGNAL message and read via `read_dbus_message`
        let mut le_signal = Vec::new();
        le_signal.extend_from_slice(&[b'l', MSG_TYPE_SIGNAL, 0, 1]);
        le_signal.extend_from_slice(&(bluefin_body.len() as u32).to_le_bytes());
        le_signal.extend_from_slice(&42u32.to_le_bytes());
        le_signal.extend_from_slice(&0u32.to_le_bytes()); // fields_len placeholder
        let push_le_field = |buf: &mut Vec<u8>, code: u8, sig: u8, val: &str| {
            let pad = (8 - (buf.len() % 8)) % 8;
            buf.resize(buf.len() + pad, 0);
            buf.extend_from_slice(&[code, 1, sig, 0]);
            if sig == b'g' {
                buf.push(val.len() as u8);
                buf.extend_from_slice(val.as_bytes());
                buf.push(0);
            } else {
                buf.extend_from_slice(&(val.len() as u32).to_le_bytes());
                buf.extend_from_slice(val.as_bytes());
                buf.push(0);
            }
        };
        push_le_field(
            &mut le_signal,
            1,
            b'o',
            "/org/freedesktop/portal/desktop/request/1_175/s2_123_0",
        );
        push_le_field(&mut le_signal, 2, b's', "org.freedesktop.portal.Request");
        push_le_field(&mut le_signal, 3, b's', "Response");
        push_le_field(&mut le_signal, 7, b's', ":1.52");
        push_le_field(&mut le_signal, 8, b'g', "ua{sv}");
        let le_fields_len = (le_signal.len() - 16) as u32;
        le_signal[12..16].copy_from_slice(&le_fields_len.to_le_bytes());
        let pad = (8 - (le_signal.len() % 8)) % 8;
        le_signal.resize(le_signal.len() + pad, 0);
        le_signal.extend_from_slice(bluefin_body);

        let mut cursor = std::io::Cursor::new(&le_signal);
        let msg = read_dbus_message(&mut cursor).unwrap();
        assert_eq!(msg.endian, Endian::Little);
        assert_eq!(msg.msg_type, MSG_TYPE_SIGNAL);
        assert_eq!(msg.serial, 42);
        assert_eq!(
            msg.path.as_deref(),
            Some("/org/freedesktop/portal/desktop/request/1_175/s2_123_0")
        );
        assert_eq!(
            msg.interface.as_deref(),
            Some("org.freedesktop.portal.Request")
        );
        assert_eq!(msg.member.as_deref(), Some("Response"));
        assert_eq!(msg.signature.as_deref(), Some("ua{sv}"));
        assert_eq!(msg.body, bluefin_body);
        assert_eq!(
            parse_portal_response_body(&msg.body, msg.endian).unwrap(),
            "/var/home/test/Pictures/Screenshot-5.png"
        );

        // 2. Big-endian ('B') D-Bus SIGNAL with a preceding non-URI dict entry + percent-encoded URI
        let mut be_body = Vec::new();
        be_body.extend_from_slice(&0u32.to_be_bytes()); // response_code = 0
        be_body.extend_from_slice(&0u32.to_be_bytes()); // array_len placeholder (offset 4..8; next is 8)
        // Entry 1 (offset 8): "color" => variant(u32, 0x12345678)
        be_body.extend_from_slice(&5u32.to_be_bytes());
        be_body.extend_from_slice(b"color\0");
        be_body.extend_from_slice(&[1, b'u', 0]);
        while be_body.len() % 4 != 0 {
            be_body.push(0);
        }
        be_body.extend_from_slice(&0x1234_5678u32.to_be_bytes());
        // Entry 2 (8-byte aligned): "uri" => variant(string, "file:///home/leo/My%20Shot.png")
        while be_body.len() % 8 != 0 {
            be_body.push(0);
        }
        let be_uri = "file:///home/leo/My%20Shot.png";
        be_body.extend_from_slice(&3u32.to_be_bytes());
        be_body.extend_from_slice(b"uri\0");
        be_body.extend_from_slice(&[1, b's', 0]);
        while be_body.len() % 4 != 0 {
            be_body.push(0);
        }
        be_body.extend_from_slice(&(be_uri.len() as u32).to_be_bytes());
        be_body.extend_from_slice(be_uri.as_bytes());
        be_body.push(0);
        let be_dict_len = (be_body.len() - 8) as u32;
        be_body[4..8].copy_from_slice(&be_dict_len.to_be_bytes());

        let mut be_msg = Vec::new();
        be_msg.extend_from_slice(&[b'B', MSG_TYPE_METHOD_RETURN, 0, 1]);
        be_msg.extend_from_slice(&(be_body.len() as u32).to_be_bytes());
        be_msg.extend_from_slice(&99u32.to_be_bytes());
        be_msg.extend_from_slice(&0u32.to_be_bytes()); // fields_len placeholder
        // Field 5 (REPLY_SERIAL = 3)
        be_msg.extend_from_slice(&[5, 1, b'u', 0]);
        be_msg.extend_from_slice(&3u32.to_be_bytes());
        // Field 2 (INTERFACE)
        be_msg.extend_from_slice(&[2, 1, b's', 0]);
        let iface = "org.freedesktop.portal.Request";
        be_msg.extend_from_slice(&(iface.len() as u32).to_be_bytes());
        be_msg.extend_from_slice(iface.as_bytes());
        be_msg.push(0);
        let be_fields_len = (be_msg.len() - 16) as u32;
        be_msg[12..16].copy_from_slice(&be_fields_len.to_be_bytes());
        while be_msg.len() % 8 != 0 {
            be_msg.push(0);
        }
        be_msg.extend_from_slice(&be_body);

        let parsed_be = parse_dbus_message(&be_msg).unwrap();
        assert_eq!(parsed_be.endian, Endian::Big);
        assert_eq!(parsed_be.msg_type, MSG_TYPE_METHOD_RETURN);
        assert_eq!(parsed_be.reply_serial, Some(3));
        assert_eq!(
            parse_portal_response_body(&parsed_be.body, parsed_be.endian).unwrap(),
            "/home/leo/My Shot.png"
        );

        // 3. Reject non-zero portal response codes (1 = cancelled, 2 = error)
        let mut cancelled_body = Vec::new();
        cancelled_body.extend_from_slice(&1u32.to_le_bytes());
        cancelled_body.extend_from_slice(&0u32.to_le_bytes());
        let cancel_err =
            parse_portal_response_body(&cancelled_body, Endian::Little).unwrap_err();
        assert!(
            cancel_err.contains("cancelled/denied") && cancel_err.contains("code 1"),
            "unexpected cancel error: {cancel_err}"
        );

        let mut denied_body = Vec::new();
        denied_body.extend_from_slice(&2u32.to_be_bytes());
        denied_body.extend_from_slice(&0u32.to_be_bytes());
        let denied_err = parse_portal_response_body(&denied_body, Endian::Big).unwrap_err();
        assert!(
            denied_err.contains("code 2"),
            "unexpected denied error: {denied_err}"
        );

        // 4. Reject oversized message (> 1 MiB) before allocation
        let mut oversized = [0u8; 16];
        oversized[0] = b'l';
        oversized[1] = MSG_TYPE_SIGNAL;
        oversized[3] = 1;
        oversized[4..8].copy_from_slice(&(2 * 1024 * 1024u32).to_le_bytes());
        let mut oversized_cursor = std::io::Cursor::new(&oversized[..]);
        let size_err = read_dbus_message(&mut oversized_cursor).unwrap_err();
        assert!(
            size_err.contains("limit"),
            "expected size limit error, got: {size_err}"
        );

        // 5. D-Bus ERROR reply formatting
        let mut err_body = Vec::new();
        let detail = "Portal service unavailable";
        err_body.extend_from_slice(&(detail.len() as u32).to_le_bytes());
        err_body.extend_from_slice(detail.as_bytes());
        err_body.push(0);
        let err_msg = DbusMessage {
            endian: Endian::Little,
            msg_type: MSG_TYPE_ERROR,
            serial: 7,
            reply_serial: Some(3),
            path: None,
            interface: None,
            member: None,
            error_name: Some("org.freedesktop.DBus.Error.ServiceUnknown".into()),
            signature: Some("s".into()),
            body: err_body,
        };
        assert_eq!(
            format_dbus_error(&err_msg),
            "org.freedesktop.DBus.Error.ServiceUnknown: Portal service unavailable"
        );
    }
}
