//! Pure-Rust (`#![forbid(unsafe_code)]`) Linux text-mode virtual console sub-adapter.
//!
//! Reads `/sys/class/tty/tty0/active`, `/dev/vcsa*` (screen dimensions, cursor, 1-byte
//! characters + 1-byte VGA color attributes), and `/dev/vcsu*` (4-byte little-endian
//! UTF-32 Unicode code points) directly with zero subprocesses and zero C libraries.

pub(crate) mod query;

use s2_engine::S2Error;
use s2_spec::{
    ConsoleScreen, ConsoleVtRecord, NamespaceAccess, NamespaceKind, NamespacePath,
    NamespaceReadReport, NamespaceSensitivity, NamespaceValue, format_vga_console_row,
};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CONSOLE_BACKEND: &str = "linux/vcsa+vcsu";
pub const CONSOLE_SETUP_ITEM_ID: &str = "priv-tty-console";

const MAX_VCSA_BYTES: u64 = 2 * 1024 * 1024;
const MAX_VCSU_BYTES: u64 = 4 * 1024 * 1024;

/// Result of passively probing Linux kernel virtual console availability (`/dev/vcsa*`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleProbe {
    pub present: bool,
    pub readable: bool,
    pub active_vt: Option<u32>,
    pub vt_count: usize,
    pub reason: Option<String>,
}

// ============================================================================
// PURE PARSERS & BINARY DECODERS (CROSS-PLATFORM UNIT-TESTED)
// ============================================================================

/// Parses `/sys/class/tty/tty0/active` (e.g. `"tty1\n"`, `"tty7\n"`, `"tty8\n"`) into a
/// 1-based virtual terminal index.
pub fn parse_active_vt(content: &str) -> Option<u32> {
    let token = content.split_whitespace().next()?;
    let lower = token.to_ascii_lowercase();
    let digits = lower.strip_prefix("tty")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let idx = digits.parse::<u32>().ok()?;
    (idx >= 1).then_some(idx)
}

/// Parses a user-supplied virtual terminal key (`"tty1"`, `"1"`, `"TTY2"`) into a
/// 1-based VT index, rejecting `0` or invalid inputs.
pub fn parse_vt_key(raw: &str) -> Option<u32> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let digits = lower.strip_prefix("tty").unwrap_or(&lower);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let idx = digits.parse::<u32>().ok()?;
    (idx >= 1).then_some(idx)
}

/// Parses the 4-byte Linux `/dev/vcsa*` header `[rows, cols, cursor_x, cursor_y]`,
/// returning `Some((rows, cols, cursor_x, cursor_y))` when `rows > 0 && cols > 0`.
pub fn parse_vcsa_header(bytes: &[u8]) -> Option<(u32, u32, u32, u32)> {
    if bytes.len() < 4 {
        return None;
    }
    let rows = bytes[0] as u32;
    let cols = bytes[1] as u32;
    let cursor_x = bytes[2] as u32;
    let cursor_y = bytes[3] as u32;
    if rows == 0 || cols == 0 {
        return None;
    }
    Some((rows, cols, cursor_x, cursor_y))
}

/// Decodes a Linux `/dev/vcsa*` buffer (optionally paired with a UTF-32 `/dev/vcsu*` buffer)
/// into a [`ConsoleScreen`] with both plain UTF-8 lines and 16-color ANSI SGR lines.
pub fn decode_vcsa_and_vcsu(
    vcsa_bytes: &[u8],
    vcsu_bytes: Option<&[u8]>,
    id: String,
    index: u32,
    active: bool,
    observed_at_ms: u64,
) -> Result<ConsoleScreen, String> {
    let (rows, cols, cursor_x, cursor_y) = parse_vcsa_header(vcsa_bytes)
        .ok_or_else(|| "invalid or truncated /dev/vcsa header (expected 4 bytes with rows > 0 and cols > 0)".to_owned())?;

    let rows_usize = rows as usize;
    let cols_usize = cols as usize;
    let cell_count = rows_usize
        .checked_mul(cols_usize)
        .ok_or_else(|| "console screen dimensions overflow".to_owned())?;
    let required_vcsa = cell_count
        .checked_mul(2)
        .and_then(|n| n.checked_add(4))
        .ok_or_else(|| "console vcsa buffer length overflow".to_owned())?;

    if vcsa_bytes.len() < required_vcsa {
        return Err(format!(
            "truncated /dev/vcsa buffer for {id}: expected at least {required_vcsa} bytes for {cols}x{rows}, got {}",
            vcsa_bytes.len()
        ));
    }

    let required_vcsu = cell_count.saturating_mul(4);
    let unicode_buf = vcsu_bytes.filter(|u| u.len() >= required_vcsu);
    let unicode = unicode_buf.is_some();

    let mut lines = Vec::with_capacity(rows_usize);
    let mut ansi_lines = Vec::with_capacity(rows_usize);
    let mut row_cells = Vec::with_capacity(cols_usize);

    for row in 0..rows_usize {
        row_cells.clear();
        for col in 0..cols_usize {
            let cell_idx = row * cols_usize + col;
            let vcsa_off = 4 + cell_idx * 2;
            let attr = vcsa_bytes[vcsa_off + 1];
            let ch = if let Some(u) = unicode_buf {
                let u_off = cell_idx * 4;
                let cp = u32::from_le_bytes([u[u_off], u[u_off + 1], u[u_off + 2], u[u_off + 3]]);
                char::from_u32(cp).unwrap_or(' ')
            } else {
                let byte = vcsa_bytes[vcsa_off];
                if (0x20..=0x7E).contains(&byte) {
                    byte as char
                } else {
                    ' '
                }
            };
            row_cells.push((ch, attr));
        }

        let (plain, ansi) = format_vga_console_row(&row_cells);
        lines.push(plain);
        ansi_lines.push(ansi);
    }

    Ok(ConsoleScreen {
        id,
        index,
        active,
        cols,
        rows,
        cursor_x,
        cursor_y,
        unicode,
        has_color: true,
        lines,
        ansi_lines,
        observed_at_ms,
    })
}

/// Converts a decoded [`ConsoleScreen`] into a [`NamespaceReadReport`], honoring explicit
/// `"text/plain"` and `"text/x-ansi"` `mime_hint` requests as UTF-8 [`NamespaceValue::Blob`]s.
pub fn console_screen_to_read_report(
    path: &NamespacePath,
    screen: ConsoleScreen,
    mime_hint: Option<&str>,
) -> NamespaceReadReport {
    let base_mime = mime_hint.map(|raw| {
        raw.split(';')
            .next()
            .unwrap_or(raw)
            .trim()
            .to_ascii_lowercase()
    });

    let value = match base_mime.as_deref() {
        Some("text/plain") => {
            let text = screen.plain_text();
            let raw_bytes = text.as_bytes().to_vec();
            let bytes = raw_bytes.len() as u64;
            let preview: String = text.chars().take(120).collect();
            NamespaceValue::Blob {
                mime: "text/plain".to_owned(),
                bytes,
                text: Some(text),
                preview,
                raw_bytes,
            }
        }
        Some("text/x-ansi") => {
            let text = screen.ansi_text();
            let raw_bytes = text.as_bytes().to_vec();
            let bytes = raw_bytes.len() as u64;
            let preview: String = text.chars().take(120).collect();
            NamespaceValue::Blob {
                mime: "text/x-ansi".to_owned(),
                bytes,
                text: Some(text),
                preview,
                raw_bytes,
            }
        }
        _ => NamespaceValue::ConsoleScreen(screen),
    };

    NamespaceReadReport {
        namespace: path.canonical.clone(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Secret,
        backend: CONSOLE_BACKEND.to_owned(),
        value,
    }
}

// ============================================================================
// PATH-PARAMETERIZED LIVE FILESYSTEM READERS
// ============================================================================

fn read_active_vt(sys_root: &Path) -> Option<u32> {
    let active_path = sys_root
        .join("class")
        .join("tty")
        .join("tty0")
        .join("active");
    let raw = fs::read_to_string(active_path).ok()?;
    parse_active_vt(&raw)
}

fn scan_vcsa_indices(dev_root: &Path) -> Vec<u32> {
    let Ok(entries) = fs::read_dir(dev_root) else {
        return Vec::new();
    };
    let mut indices = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else {
            continue;
        };
        let Some(suffix) = name.strip_prefix("vcsa") else {
            continue;
        };
        if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(idx) = suffix.parse::<u32>()
            && idx >= 1
        {
            indices.push(idx);
        }
    }
    indices.sort_unstable();
    indices.dedup();
    indices
}

fn read_bounded_file(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let mut buf = Vec::new();
    file.take(limit).read_to_end(&mut buf)?;
    Ok(buf)
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

/// Passively probes whether Linux `/dev/vcsa*` virtual consoles exist and are readable
/// by the current caller without mutating any host state.
pub fn probe_console_availability(dev_root: &Path, sys_root: &Path) -> ConsoleProbe {
    let active_vt = read_active_vt(sys_root);
    let indices = scan_vcsa_indices(dev_root);
    let has_alias = dev_root.join("vcsa").exists();
    let present = has_alias || !indices.is_empty();

    if !present {
        return ConsoleProbe {
            present: false,
            readable: false,
            active_vt,
            vt_count: 0,
            reason: Some("no /dev/vcsa* virtual console devices present on this host".to_owned()),
        };
    }

    let mut candidates: Vec<String> = Vec::with_capacity(3);
    if indices.contains(&1) || dev_root.join("vcsa1").exists() {
        candidates.push("vcsa1".to_owned());
    }
    if has_alias {
        candidates.push("vcsa".to_owned());
    }
    if let Some(&first) = indices.first() {
        let first_name = format!("vcsa{first}");
        if !candidates.contains(&first_name) {
            candidates.push(first_name);
        }
    }

    let mut denied_name: Option<String> = None;
    let mut other_err: Option<(String, String)> = None;

    for name in &candidates {
        match File::open(dev_root.join(name)) {
            Ok(_) => {
                return ConsoleProbe {
                    present: true,
                    readable: true,
                    active_vt,
                    vt_count: indices.len(),
                    reason: None,
                };
            }
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                if denied_name.is_none() {
                    denied_name = Some(name.clone());
                }
            }
            Err(e) => {
                if other_err.is_none() {
                    other_err = Some((name.clone(), e.to_string()));
                }
            }
        }
    }

    let reason = if let Some(name) = denied_name {
        Some(format!(
            "permission denied reading /dev/{name} (add user to the `tty` group; run `s2 setup --check --category privileges`)"
        ))
    } else if let Some((name, err)) = other_err {
        Some(format!("unable to open /dev/{name}: {err}"))
    } else {
        Some("virtual console devices are not readable".to_owned())
    };

    ConsoleProbe {
        present: true,
        readable: false,
        active_vt,
        vt_count: indices.len(),
        reason,
    }
}

/// Lists discovered kernel virtual terminals (`vcsa1..vcsaN`) from `dev_root` and `sys_root`.
///
/// Even when reading a VT header fails with `PermissionDenied`, the discovered VT record is
/// still emitted honestly with `readable: false, cols: 0, rows: 0`.
pub fn list_console_vts_from(
    dev_root: &Path,
    sys_root: &Path,
) -> Result<Vec<ConsoleVtRecord>, S2Error> {
    let active_vt = read_active_vt(sys_root);
    let indices = scan_vcsa_indices(dev_root);

    if indices.is_empty() {
        let alias_path = dev_root.join("vcsa");
        if alias_path.exists() {
            let idx = active_vt.unwrap_or(1);
            let (readable, rows, cols, cursor_x, cursor_y) = read_vcsa_header_at(&alias_path);
            let unicode = dev_root.join("vcsu").exists();
            return Ok(vec![ConsoleVtRecord {
                id: format!("tty{idx}"),
                index: idx,
                active: true,
                cols,
                rows,
                cursor_x,
                cursor_y,
                unicode,
                readable,
                device_path: "/dev/vcsa".to_owned(),
            }]);
        }

        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.console.inventory".to_owned(),
            host: "linux".to_owned(),
            reason: "no /dev/vcsa* virtual console devices present on this host".to_owned(),
            siblings: Vec::new(),
        });
    }

    let mut records = Vec::with_capacity(indices.len());
    for index in indices {
        let vcsa_path = dev_root.join(format!("vcsa{index}"));
        let vcsu_path = dev_root.join(format!("vcsu{index}"));
        let (readable, rows, cols, cursor_x, cursor_y) = read_vcsa_header_at(&vcsa_path);
        records.push(ConsoleVtRecord {
            id: format!("tty{index}"),
            index,
            active: active_vt == Some(index),
            cols,
            rows,
            cursor_x,
            cursor_y,
            unicode: vcsu_path.exists(),
            readable,
            device_path: format!("/dev/vcsa{index}"),
        });
    }

    Ok(records)
}

fn read_vcsa_header_at(path: &Path) -> (bool, u32, u32, u32, u32) {
    let Ok(mut file) = File::open(path) else {
        return (false, 0, 0, 0, 0);
    };
    let mut hdr = [0u8; 4];
    if file.read_exact(&mut hdr).is_err() {
        return (false, 0, 0, 0, 0);
    }
    match parse_vcsa_header(&hdr) {
        Some((rows, cols, cursor_x, cursor_y)) => (true, rows, cols, cursor_x, cursor_y),
        None => (false, 0, 0, 0, 0),
    }
}

/// Reads the live text-mode screen buffer for either the active virtual terminal (`vt_key == None`)
/// or an explicitly targeted VT (`Some("tty1")`, `Some("1")`, etc.).
pub fn read_console_screen_from(
    dev_root: &Path,
    sys_root: &Path,
    vt_key: Option<&str>,
) -> Result<ConsoleScreen, S2Error> {
    let active_vt = read_active_vt(sys_root);

    let (index, id, vcsa_path, vcsu_path, device_label, namespace_label): (
        u32,
        String,
        PathBuf,
        PathBuf,
        String,
        String,
    ) = match vt_key {
        Some(raw_key) => {
            let Some(idx) = parse_vt_key(raw_key) else {
                return Err(S2Error::NotFound {
                    domain: "console".to_owned(),
                    id: raw_key.to_owned(),
                });
            };
            let id = format!("tty{idx}");
            (
                idx,
                id.clone(),
                dev_root.join(format!("vcsa{idx}")),
                dev_root.join(format!("vcsu{idx}")),
                format!("/dev/vcsa{idx}"),
                format!("system.console/{id}"),
            )
        }
        None => {
            if let Some(idx) = active_vt {
                let id = format!("tty{idx}");
                let numbered_vcsa = dev_root.join(format!("vcsa{idx}"));
                if numbered_vcsa.exists() {
                    (
                        idx,
                        id,
                        numbered_vcsa,
                        dev_root.join(format!("vcsu{idx}")),
                        format!("/dev/vcsa{idx}"),
                        "system.console".to_owned(),
                    )
                } else if dev_root.join("vcsa").exists() {
                    (
                        idx,
                        id,
                        dev_root.join("vcsa"),
                        dev_root.join("vcsu"),
                        "/dev/vcsa".to_owned(),
                        "system.console".to_owned(),
                    )
                } else {
                    (
                        idx,
                        id,
                        numbered_vcsa,
                        dev_root.join(format!("vcsu{idx}")),
                        format!("/dev/vcsa{idx}"),
                        "system.console".to_owned(),
                    )
                }
            } else if dev_root.join("vcsa").exists() {
                (
                    1,
                    "tty1".to_owned(),
                    dev_root.join("vcsa"),
                    dev_root.join("vcsu"),
                    "/dev/vcsa".to_owned(),
                    "system.console".to_owned(),
                )
            } else if dev_root.join("vcsa1").exists() {
                (
                    1,
                    "tty1".to_owned(),
                    dev_root.join("vcsa1"),
                    dev_root.join("vcsu1"),
                    "/dev/vcsa1".to_owned(),
                    "system.console".to_owned(),
                )
            } else {
                return Err(S2Error::CapabilityUnavailable {
                    namespace: "system.console".to_owned(),
                    host: "linux".to_owned(),
                    reason: "no /dev/vcsa* virtual console devices present on this host".to_owned(),
                    siblings: Vec::new(),
                });
            }
        }
    };

    let vcsa_bytes = match read_bounded_file(&vcsa_path, MAX_VCSA_BYTES) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            return Err(S2Error::CapabilityUnavailable {
                namespace: namespace_label,
                host: "linux".to_owned(),
                reason: format!(
                    "permission denied reading {device_label} — add your user to the `tty` group (see `s2 setup --check --category privileges`)"
                ),
                siblings: vec!["system.console.inventory".to_owned()],
            });
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if vt_key.is_none() && scan_vcsa_indices(dev_root).is_empty() && !dev_root.join("vcsa").exists() {
                return Err(S2Error::CapabilityUnavailable {
                    namespace: namespace_label,
                    host: "linux".to_owned(),
                    reason: "no /dev/vcsa* virtual console devices present on this host".to_owned(),
                    siblings: Vec::new(),
                });
            }
            return Err(S2Error::NotFound {
                domain: "console".to_owned(),
                id,
            });
        }
        Err(e) => {
            return Err(S2Error::Adapter(format!(
                "failed to read {device_label}: {e}"
            )));
        }
    };

    let vcsu_bytes = read_bounded_file(&vcsu_path, MAX_VCSU_BYTES).ok();
    let active = active_vt.map(|a| a == index).unwrap_or(vt_key.is_none());
    let observed_at_ms = now_epoch_ms();

    decode_vcsa_and_vcsu(
        &vcsa_bytes,
        vcsu_bytes.as_deref(),
        id,
        index,
        active,
        observed_at_ms,
    )
    .map_err(S2Error::Adapter)
}

/// Replaces the placeholder host name inside [`S2Error::CapabilityUnavailable`] with the real host label.
pub(crate) fn attach_host(err: S2Error, host_name: &str) -> S2Error {
    match err {
        S2Error::CapabilityUnavailable {
            namespace,
            reason,
            siblings,
            ..
        } => S2Error::CapabilityUnavailable {
            namespace,
            host: host_name.to_owned(),
            reason,
            siblings,
        },
        other => other,
    }
}

// ============================================================================
// UNIT TESTS (RUN CROSS-PLATFORM ON WINDOWS & LINUX)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn make_temp_root(tag: &str) -> PathBuf {
        let id = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "s2-linux-console-test-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test root");
        dir
    }

    fn build_synthetic_buffers(
        rows: u8,
        cols: u8,
        cursor_x: u8,
        cursor_y: u8,
        grid: &[Vec<(char, u8)>],
    ) -> (Vec<u8>, Vec<u8>) {
        let mut vcsa = Vec::with_capacity(4 + (rows as usize) * (cols as usize) * 2);
        let mut vcsu = Vec::with_capacity((rows as usize) * (cols as usize) * 4);
        vcsa.extend_from_slice(&[rows, cols, cursor_x, cursor_y]);

        for r in 0..rows as usize {
            for c in 0..cols as usize {
                let (ch, attr) = grid
                    .get(r)
                    .and_then(|line| line.get(c))
                    .copied()
                    .unwrap_or((' ', 0x07));
                let ascii_byte = if ch.is_ascii() && (0x20..=0x7E).contains(&(ch as u32)) {
                    ch as u8
                } else {
                    b'?'
                };
                vcsa.push(ascii_byte);
                vcsa.push(attr);
                vcsu.extend_from_slice(&(ch as u32).to_le_bytes());
            }
        }
        (vcsa, vcsu)
    }

    #[test]
    fn parse_active_vt_and_vt_key_cover_valid_and_invalid_inputs() {
        assert_eq!(parse_active_vt("tty1\n"), Some(1));
        assert_eq!(parse_active_vt("tty7\n"), Some(7));
        assert_eq!(parse_active_vt("tty8\n"), Some(8));
        assert_eq!(parse_active_vt("  TTY12 \r\n"), Some(12));
        assert_eq!(parse_active_vt("tty0\n"), None);
        assert_eq!(parse_active_vt("ttyS0\n"), None);
        assert_eq!(parse_active_vt(""), None);

        assert_eq!(parse_vt_key("tty1"), Some(1));
        assert_eq!(parse_vt_key("1"), Some(1));
        assert_eq!(parse_vt_key("TTY2"), Some(2));
        assert_eq!(parse_vt_key(" 63 "), Some(63));
        assert_eq!(parse_vt_key("0"), None);
        assert_eq!(parse_vt_key("tty0"), None);
        assert_eq!(parse_vt_key("tty"), None);
        assert_eq!(parse_vt_key("-1"), None);
        assert_eq!(parse_vt_key("+1"), None);
        assert_eq!(parse_vt_key("tty1a"), None);
        assert_eq!(parse_vt_key(""), None);
    }

    #[test]
    fn parse_vcsa_header_validates_bounds_and_non_zero_dimensions() {
        assert_eq!(parse_vcsa_header(&[25, 80, 4, 12]), Some((25, 80, 4, 12)));
        assert_eq!(
            parse_vcsa_header(&[50, 132, 0, 49, 0x20, 0x07]),
            Some((50, 132, 0, 49))
        );
        assert_eq!(parse_vcsa_header(&[25, 80, 0]), None);
        assert_eq!(parse_vcsa_header(&[0, 80, 0, 0]), None);
        assert_eq!(parse_vcsa_header(&[25, 0, 0, 0]), None);
        assert_eq!(parse_vcsa_header(&[]), None);
    }

    #[test]
    fn decode_vcsa_and_vcsu_preserves_unicode_box_drawing_vga_colors_and_fallback() {
        // Row 0: "┌──┐" in default white-on-black (0x07)
        // Row 1: "│OK│" with "OK" in bright green (0x0A)
        // Row 2: "WARN" in bright yellow (0x0E)
        let grid = vec![
            vec![('┌', 0x07), ('─', 0x07), ('─', 0x07), ('┐', 0x07)],
            vec![('│', 0x07), ('O', 0x0A), ('K', 0x0A), ('│', 0x07)],
            vec![('W', 0x0E), ('A', 0x0E), ('R', 0x0E), ('N', 0x0E)],
        ];
        let (vcsa, vcsu) = build_synthetic_buffers(3, 4, 2, 1, &grid);

        let screen = decode_vcsa_and_vcsu(
            &vcsa,
            Some(&vcsu),
            "tty1".to_owned(),
            1,
            true,
            1_700_000_000_000,
        )
        .expect("unicode vcsa+vcsu decode");

        assert_eq!(screen.id, "tty1");
        assert_eq!(screen.index, 1);
        assert!(screen.active);
        assert_eq!(screen.rows, 3);
        assert_eq!(screen.cols, 4);
        assert_eq!(screen.cursor_x, 2);
        assert_eq!(screen.cursor_y, 1);
        assert!(screen.unicode);
        assert!(screen.has_color);
        assert_eq!(screen.lines, vec!["┌──┐", "│OK│", "WARN"]);
        assert!(
            screen.ansi_lines[1].contains("\x1b[92;40mOK"),
            "expected bright green ANSI SGR for OK, got {:?}",
            screen.ansi_lines[1]
        );
        assert!(
            screen.ansi_lines[2].contains("\x1b[93;40mWARN"),
            "expected bright yellow ANSI SGR for WARN, got {:?}",
            screen.ansi_lines[2]
        );

        // Fallback when vcsu is absent: 1-byte ASCII + non-ASCII/control mapped to space.
        let mut vcsa_only = vec![1, 6, 3, 0];
        // "Hi" + 0x01 (control -> ' ') + 0xB3 (non-ASCII -> ' ') + "!" + ' '
        let cells: [(u8, u8); 6] = [
            (b'H', 0x07),
            (b'i', 0x07),
            (0x01, 0x07),
            (0xB3, 0x07),
            (b'!', 0x0A),
            (b' ', 0x07),
        ];
        for (ch_byte, attr) in cells {
            vcsa_only.push(ch_byte);
            vcsa_only.push(attr);
        }
        let fallback = decode_vcsa_and_vcsu(
            &vcsa_only,
            None,
            "tty2".to_owned(),
            2,
            false,
            1_700_000_000_001,
        )
        .expect("vcsa-only fallback decode");
        assert!(!fallback.unicode);
        assert!(fallback.has_color);
        assert_eq!(fallback.lines, vec!["Hi  !"]);
        assert!(fallback.ansi_lines[0].contains("\x1b[92;40m!"));

        // Truncated vcsa buffer fails cleanly.
        let truncated = decode_vcsa_and_vcsu(&[2, 4, 0, 0, b'A', 0x07], None, "tty1".into(), 1, true, 0);
        assert!(truncated.is_err());

        // MIME report rendering for text/plain, text/x-ansi, and default ConsoleScreen.
        let path = NamespacePath::parse("console/tty1").unwrap();
        let default_rep = console_screen_to_read_report(&path, screen.clone(), None);
        assert!(matches!(default_rep.value, NamespaceValue::ConsoleScreen(_)));

        let plain_rep = console_screen_to_read_report(&path, screen.clone(), Some("text/plain"));
        match plain_rep.value {
            NamespaceValue::Blob {
                mime,
                text,
                raw_bytes,
                ..
            } => {
                assert_eq!(mime, "text/plain");
                assert_eq!(text.as_deref(), Some("┌──┐\n│OK│\nWARN"));
                assert_eq!(raw_bytes, "┌──┐\n│OK│\nWARN".as_bytes());
            }
            other => panic!("expected Blob for text/plain, got {other:?}"),
        }

        let ansi_rep = console_screen_to_read_report(&path, screen.clone(), Some("text/x-ansi"));
        match ansi_rep.value {
            NamespaceValue::Blob {
                mime,
                text,
                raw_bytes,
                ..
            } => {
                assert_eq!(mime, "text/x-ansi");
                let expected = screen.ansi_text();
                assert_eq!(text.as_deref(), Some(expected.as_str()));
                assert_eq!(raw_bytes, expected.as_bytes());
            }
            other => panic!("expected Blob for text/x-ansi, got {other:?}"),
        }
    }

    #[test]
    fn list_vts_and_read_screen_from_simulated_dev_and_sys_roots() {
        let root = make_temp_root("sim");
        let dev_root = root.join("dev");
        let sys_root = root.join("sys");
        fs::create_dir_all(&dev_root).unwrap();
        fs::create_dir_all(sys_root.join("class/tty/tty0")).unwrap();

        // Active VT is tty1.
        fs::write(sys_root.join("class/tty/tty0/active"), "tty1\n").unwrap();

        // tty1 has both vcsa1 and vcsu1 (Unicode + green OK).
        let grid1 = vec![
            vec![('┌', 0x07), ('─', 0x07), ('┐', 0x07), (' ', 0x07)],
            vec![('O', 0x0A), ('K', 0x0A), (' ', 0x07), (' ', 0x07)],
        ];
        let (vcsa1, vcsu1) = build_synthetic_buffers(2, 4, 2, 1, &grid1);
        fs::write(dev_root.join("vcsa1"), &vcsa1).unwrap();
        fs::write(dev_root.join("vcsu1"), &vcsu1).unwrap();

        // tty2 has vcsa2 only (no vcsu2).
        let grid2 = vec![vec![('l', 0x07), ('o', 0x07), ('g', 0x07), ('2', 0x0E)]];
        let (vcsa2, _vcsu2) = build_synthetic_buffers(1, 4, 3, 0, &grid2);
        fs::write(dev_root.join("vcsa2"), &vcsa2).unwrap();

        // Non-numeric / unrelated files in /dev must be ignored.
        fs::write(dev_root.join("vcsa0"), [1, 1, 0, 0, b' ', 0x07]).unwrap();
        fs::write(dev_root.join("vcsafoo"), b"junk").unwrap();

        let probe = probe_console_availability(&dev_root, &sys_root);
        assert!(probe.present);
        assert!(probe.readable);
        assert_eq!(probe.active_vt, Some(1));
        assert_eq!(probe.vt_count, 2);
        assert!(probe.reason.is_none());

        let vts = list_console_vts_from(&dev_root, &sys_root).expect("list vts");
        assert_eq!(vts.len(), 2);
        assert_eq!(vts[0].id, "tty1");
        assert_eq!(vts[0].index, 1);
        assert!(vts[0].active);
        assert!(vts[0].unicode);
        assert!(vts[0].readable);
        assert_eq!(vts[0].cols, 4);
        assert_eq!(vts[0].rows, 2);
        assert_eq!(vts[0].cursor_x, 2);
        assert_eq!(vts[0].cursor_y, 1);
        assert_eq!(vts[0].device_path, "/dev/vcsa1");

        assert_eq!(vts[1].id, "tty2");
        assert_eq!(vts[1].index, 2);
        assert!(!vts[1].active);
        assert!(!vts[1].unicode);
        assert!(vts[1].readable);
        assert_eq!(vts[1].cols, 4);
        assert_eq!(vts[1].rows, 1);
        assert_eq!(vts[1].device_path, "/dev/vcsa2");

        // Active VT screen (vt_key = None) reads tty1 with Unicode.
        let active_screen = read_console_screen_from(&dev_root, &sys_root, None).expect("active screen");
        assert_eq!(active_screen.id, "tty1");
        assert!(active_screen.active);
        assert!(active_screen.unicode);
        assert_eq!(active_screen.lines, vec!["┌─┐", "OK"]);

        // Explicit key "2" and "TTY2" read tty2 without Unicode.
        let vt2_screen = read_console_screen_from(&dev_root, &sys_root, Some("TTY2")).expect("tty2 screen");
        assert_eq!(vt2_screen.id, "tty2");
        assert!(!vt2_screen.active);
        assert!(!vt2_screen.unicode);
        assert_eq!(vt2_screen.lines, vec!["log2"]);

        // Missing VT returns NotFound.
        let missing = read_console_screen_from(&dev_root, &sys_root, Some("tty9")).unwrap_err();
        assert!(matches!(missing, S2Error::NotFound { domain, id } if domain == "console" && id == "tty9"));

        // Unreadable/malformed vcsa3 header still emits VT record with readable: false, cols: 0, rows: 0.
        fs::write(dev_root.join("vcsa3"), b"").unwrap();
        let vts_with_unreadable = list_console_vts_from(&dev_root, &sys_root).expect("list vts with vcsa3");
        assert_eq!(vts_with_unreadable.len(), 3);
        assert_eq!(vts_with_unreadable[2].id, "tty3");
        assert!(!vts_with_unreadable[2].readable);
        assert_eq!(vts_with_unreadable[2].cols, 0);
        assert_eq!(vts_with_unreadable[2].rows, 0);

        // Fallback when /sys/class/tty/tty0/active is absent and /dev/vcsa exists -> defaults to tty1.
        let alias_dev = root.join("alias-dev");
        let empty_sys = root.join("empty-sys");
        fs::create_dir_all(&alias_dev).unwrap();
        fs::create_dir_all(&empty_sys).unwrap();
        fs::write(alias_dev.join("vcsa"), &vcsa1).unwrap();
        fs::write(alias_dev.join("vcsu"), &vcsu1).unwrap();
        let alias_probe = probe_console_availability(&alias_dev, &empty_sys);
        assert!(alias_probe.present);
        assert!(alias_probe.readable);
        let alias_screen = read_console_screen_from(&alias_dev, &empty_sys, None).expect("vcsa alias screen");
        assert_eq!(alias_screen.id, "tty1");
        assert_eq!(alias_screen.index, 1);
        assert!(alias_screen.active);
        assert!(alias_screen.unicode);

        // Absent /dev/vcsa* returns present == false and CapabilityUnavailable.
        let empty_dev = root.join("empty-dev");
        fs::create_dir_all(&empty_dev).unwrap();
        let absent_probe = probe_console_availability(&empty_dev, &sys_root);
        assert!(!absent_probe.present);
        assert!(!absent_probe.readable);
        assert!(matches!(
            list_console_vts_from(&empty_dev, &sys_root),
            Err(S2Error::CapabilityUnavailable { .. })
        ));
        assert!(matches!(
            read_console_screen_from(&empty_dev, &sys_root, None),
            Err(S2Error::CapabilityUnavailable { .. })
        ));

        let _ = fs::remove_dir_all(&root);
    }
}
