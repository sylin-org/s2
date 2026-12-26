use crate::elapsed_ms;
use crate::win32_util::{from_wide_slice, to_wide};
use s2_engine::S2Error;
use s2_spec::{
    ClipboardMimeEntry, NamespaceAccess, NamespaceKind, NamespaceReadReport, NamespaceReceipt,
    NamespaceSensitivity, NamespaceValue,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, POINT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
use windows::core::{BOOL, PCWSTR};

pub const CLIPBOARD_BACKEND: &str = "windows/win32-clipboard";

const CF_UNICODETEXT_U32: u32 = CF_UNICODETEXT.0 as u32;
const CF_DIB_U32: u32 = CF_DIB.0 as u32;
const CF_DIBV5_U32: u32 = CF_DIBV5.0 as u32;
const CF_HDROP_U32: u32 = CF_HDROP.0 as u32;

/// RAII Win32 clipboard lock guard ensuring `CloseClipboard` always runs.
struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> Result<Self, S2Error> {
        for attempt in 0..5 {
            // SAFETY: Passing `None` associates the open clipboard with the current task.
            if unsafe { OpenClipboard(Some(HWND::default())) }.is_ok() {
                return Ok(Self);
            }
            if attempt < 4 {
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        Err(S2Error::Adapter(
            "failed to open Win32 clipboard after 5 attempts (locked by another process)".into(),
        ))
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Paired 1-to-1 with a successful `OpenClipboard`.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// RAII guard for `GlobalLock` / `GlobalUnlock`.
struct GlobalLockGuard {
    hglobal: HGLOBAL,
    ptr: *mut c_void,
}

impl GlobalLockGuard {
    fn lock(hglobal: HGLOBAL) -> Result<Self, S2Error> {
        // SAFETY: Caller supplies a valid Win32 `HGLOBAL`.
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return Err(S2Error::Adapter("GlobalLock returned null".into()));
        }
        Ok(Self { hglobal, ptr })
    }

    fn as_bytes(&self) -> &[u8] {
        // SAFETY: `self.hglobal` is locked; `GlobalSize` returns the allocated byte size.
        let size = unsafe { GlobalSize(self.hglobal) };
        if size == 0 {
            return &[];
        }
        // SAFETY: `self.ptr` is non-null and valid for `size` bytes while locked.
        unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), size) }
    }
}

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        // SAFETY: Paired 1-to-1 with `GlobalLock`.
        unsafe {
            let _ = GlobalUnlock(self.hglobal);
        }
    }
}

fn register_format(name: &str) -> Result<u32, S2Error> {
    let wide = to_wide(name);
    // SAFETY: `wide` is NUL-terminated UTF-16.
    let id = unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) };
    if id == 0 {
        return Err(S2Error::Adapter(format!(
            "RegisterClipboardFormatW(`{name}`) failed"
        )));
    }
    Ok(id)
}

fn format_name(format: u32) -> Option<String> {
    let mut buf = [0u16; 256];
    // SAFETY: `buf` is a writable UTF-16 buffer.
    let len = unsafe { GetClipboardFormatNameW(format, &mut buf) };
    if len <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn format_available(format: u32) -> bool {
    // SAFETY: `IsClipboardFormatAvailable` is a pure read-only Win32 query.
    unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

pub(crate) fn normalize_mime(raw: &str) -> String {
    let base = raw
        .split(';')
        .next()
        .unwrap_or(raw)
        .trim()
        .to_ascii_lowercase();
    if base.is_empty() {
        "text/plain".into()
    } else {
        base
    }
}

fn mime_kind(mime: &str) -> &'static str {
    if mime == "text/uri-list" {
        "files"
    } else if mime.starts_with("text/") {
        "text"
    } else if mime.starts_with("image/") {
        "image"
    } else {
        "binary"
    }
}

fn looks_like_mime(name: &str) -> bool {
    let Some((lhs, rhs)) = name.split_once('/') else {
        return false;
    };
    !lhs.is_empty()
        && !rhs.is_empty()
        && !rhs.contains('/')
        && !name.chars().any(char::is_whitespace)
        && lhs
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.'))
}

fn classify_win32_format(format: u32) -> Option<(String, &'static str)> {
    match format {
        CF_UNICODETEXT_U32 => Some(("text/plain".into(), "text")),
        CF_DIB_U32 | CF_DIBV5_U32 => Some(("image/bmp".into(), "image")),
        CF_HDROP_U32 => Some(("text/uri-list".into(), "files")),
        other => {
            let name = format_name(other)?;
            let trimmed = name.trim();
            if trimmed.eq_ignore_ascii_case("HTML Format") {
                Some(("text/html".into(), "text"))
            } else if trimmed.eq_ignore_ascii_case("PNG") {
                Some(("image/png".into(), "image"))
            } else if trimmed.eq_ignore_ascii_case("image/jpeg")
                || trimmed.eq_ignore_ascii_case("JFIF")
            {
                Some(("image/jpeg".into(), "image"))
            } else if trimmed.eq_ignore_ascii_case("image/bmp") {
                Some(("image/bmp".into(), "image"))
            } else if looks_like_mime(trimmed) {
                let norm = normalize_mime(trimmed);
                let kind = mime_kind(&norm);
                Some((norm, kind))
            } else {
                None
            }
        }
    }
}

/// Strips the Windows `CF_HTML` header envelope, returning the inner HTML fragment or document.
pub(crate) fn strip_cf_html(raw: &[u8]) -> String {
    let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
    let text = String::from_utf8_lossy(trimmed);

    let parse_offset = |label: &str| -> Option<usize> {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix(label) {
                return rest.trim().parse::<usize>().ok();
            }
        }
        None
    };

    if let (Some(sf), Some(ef)) = (parse_offset("StartFragment:"), parse_offset("EndFragment:"))
        && sf <= ef
        && ef <= trimmed.len()
    {
        return String::from_utf8_lossy(&trimmed[sf..ef]).into_owned();
    }
    if let (Some(sh), Some(eh)) = (parse_offset("StartHTML:"), parse_offset("EndHTML:"))
        && sh <= eh
        && eh <= trimmed.len()
    {
        return String::from_utf8_lossy(&trimmed[sh..eh]).into_owned();
    }
    if let Some(start) = text.find("<!--StartFragment-->") {
        let after = &text[start + "<!--StartFragment-->".len()..];
        if let Some(end) = after.find("<!--EndFragment-->") {
            return after[..end].to_owned();
        }
    }
    text.into_owned()
}

/// Wraps an HTML snippet in a valid Windows `CF_HTML` (`Version:0.9`) clipboard envelope
/// with exact byte offsets and trailing NUL byte.
pub(crate) fn wrap_cf_html(html: &str) -> Vec<u8> {
    const HEADER_TEMPLATE: &str = "Version:0.9\r\n\
StartHTML:0000000000\r\n\
EndHTML:0000000000\r\n\
StartFragment:0000000000\r\n\
EndFragment:0000000000\r\n";
    const PREFIX: &str = "<html>\r\n<body>\r\n<!--StartFragment-->";
    const SUFFIX: &str = "<!--EndFragment-->\r\n</body>\r\n</html>\r\n";

    let header_len = HEADER_TEMPLATE.len();
    let start_html = header_len;
    let start_fragment = start_html + PREFIX.len();
    let end_fragment = start_fragment + html.len();
    let end_html = end_fragment + SUFFIX.len();

    let header = format!(
        "Version:0.9\r\n\
StartHTML:{start_html:010}\r\n\
EndHTML:{end_html:010}\r\n\
StartFragment:{start_fragment:010}\r\n\
EndFragment:{end_fragment:010}\r\n"
    );
    debug_assert_eq!(header.len(), header_len);

    let mut out = Vec::with_capacity(end_html + 1);
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(PREFIX.as_bytes());
    out.extend_from_slice(html.as_bytes());
    out.extend_from_slice(SUFFIX.as_bytes());
    out.push(0);
    out
}

/// Prepends a valid 14-byte `BITMAPFILEHEADER` to raw `CF_DIB` / `CF_DIBV5` bytes so the
/// resulting buffer is a standard `.bmp` file.
pub(crate) fn wrap_dib_as_bmp(dib: &[u8]) -> Vec<u8> {
    if dib.len() >= 2 && &dib[0..2] == b"BM" {
        return dib.to_vec();
    }
    let header_size = 14usize;
    let bf_size = (header_size + dib.len()).min(u32::MAX as usize) as u32;

    let bf_off_bits: u32 = if dib.len() >= 40 {
        let bi_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]);
        let bi_bit_count = u16::from_le_bytes([dib[14], dib[15]]);
        let bi_compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
        let bi_clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]);
        let palette_bytes = if bi_clr_used > 0 {
            bi_clr_used.saturating_mul(4)
        } else if bi_bit_count <= 8 && bi_bit_count > 0 {
            (1u32 << bi_bit_count).saturating_mul(4)
        } else if bi_size == 40 && bi_compression == 3 {
            // BI_BITFIELDS on BITMAPINFOHEADER appends 3 DWORD color masks
            12
        } else {
            0
        };
        (header_size as u32)
            .saturating_add(bi_size)
            .saturating_add(palette_bytes)
            .min(bf_size)
    } else {
        (header_size as u32).min(bf_size)
    };

    let mut bmp = Vec::with_capacity(header_size + dib.len());
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&bf_size.to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&bf_off_bits.to_le_bytes());
    bmp.extend_from_slice(dib);
    bmp
}

/// Strips the 14-byte `BITMAPFILEHEADER` from a `.bmp` file to obtain `CF_DIB` payload bytes.
pub(crate) fn strip_bmp_file_header(data: &[u8]) -> &[u8] {
    if data.len() > 14 && &data[0..2] == b"BM" {
        &data[14..]
    } else {
        data
    }
}

pub(crate) fn path_to_file_uri(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut encoded = String::with_capacity(normalized.len() + 8);
    if normalized.starts_with("//") {
        encoded.push_str("file:");
    } else if normalized.starts_with('/') {
        encoded.push_str("file://");
    } else {
        encoded.push_str("file:///");
    }
    for b in normalized.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                encoded.push(b as char)
            }
            _ => {
                encoded.push('%');
                encoded.push_str(&format!("{b:02X}"));
            }
        }
    }
    encoded
}

pub(crate) fn file_uri_to_path(line: &str) -> String {
    let trimmed = line.trim();
    let rest = if let Some(s) = trimmed.strip_prefix("file:///") {
        s
    } else if let Some(s) = trimmed.strip_prefix("file://") {
        s
    } else {
        return trimmed.to_owned();
    };

    // Percent-decode UTF-8 bytes
    let bytes = rest.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Ok(hi), Ok(lo)) = (
                u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 2]).unwrap_or(""), 16),
                u8::from_str_radix(std::str::from_utf8(&bytes[i + 2..i + 3]).unwrap_or(""), 16),
            )
        {
            decoded.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&decoded).replace('/', "\\")
}

fn read_raw_format(format: u32) -> Result<Vec<u8>, S2Error> {
    // SAFETY: Clipboard is open via `ClipboardGuard`.
    let handle = unsafe { GetClipboardData(format) }
        .map_err(|e| S2Error::Adapter(format!("GetClipboardData({format}) failed: {e}")))?;
    let hglobal = HGLOBAL(handle.0);
    let guard = GlobalLockGuard::lock(hglobal)?;
    Ok(guard.as_bytes().to_vec())
}

fn read_unicode_text() -> Result<String, S2Error> {
    let bytes = read_raw_format(CF_UNICODETEXT_U32)?;
    let wide: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_ne_bytes(c))
        .collect();
    Ok(from_wide_slice(&wide))
}

fn read_hdrop_uris() -> Result<String, S2Error> {
    // SAFETY: Clipboard is open via `ClipboardGuard`; `CF_HDROP` returns an `HDROP` handle.
    let handle = unsafe { GetClipboardData(CF_HDROP_U32) }
        .map_err(|e| S2Error::Adapter(format!("GetClipboardData(CF_HDROP) failed: {e}")))?;
    let hdrop = HDROP(handle.0);
    // SAFETY: `hdrop` is valid while clipboard remains open.
    let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
    let mut lines = Vec::with_capacity(count as usize);
    for i in 0..count {
        // SAFETY: Querying length of path `i`.
        let len = unsafe { DragQueryFileW(hdrop, i, None) };
        let mut buf = vec![0u16; len as usize + 1];
        // SAFETY: `buf` has length `len + 1`.
        let written = unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) };
        if written > 0 {
            let path = from_wide_slice(&buf[..written as usize]);
            lines.push(path_to_file_uri(&path));
        }
    }
    Ok(lines.join("\r\n"))
}

fn read_format_payload(format: u32, mime: &str) -> Result<Vec<u8>, S2Error> {
    match format {
        CF_UNICODETEXT_U32 => Ok(read_unicode_text()?.into_bytes()),
        CF_DIB_U32 | CF_DIBV5_U32 => {
            let dib = read_raw_format(format)?;
            Ok(wrap_dib_as_bmp(&dib))
        }
        CF_HDROP_U32 => Ok(read_hdrop_uris()?.into_bytes()),
        _ if mime == "text/html" => {
            let raw = read_raw_format(format)?;
            Ok(strip_cf_html(&raw).into_bytes())
        }
        _ => read_raw_format(format),
    }
}

fn write_hglobal_format(format: u32, bytes: &[u8]) -> Result<(), S2Error> {
    // SAFETY: Allocate moveable global memory of `bytes.len().max(1)` bytes.
    let alloc_size = bytes.len().max(1);
    let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, alloc_size) }
        .map_err(|e| S2Error::Adapter(format!("GlobalAlloc({alloc_size}) failed: {e}")))?;
    {
        let lock = match GlobalLockGuard::lock(hglobal) {
            Ok(g) => g,
            Err(e) => {
                // SAFETY: `SetClipboardData` was not called yet; we still own `hglobal`.
                unsafe {
                    let _ = GlobalFree(Some(hglobal));
                }
                return Err(e);
            }
        };
        if !bytes.is_empty() {
            // SAFETY: `lock.ptr` points to `alloc_size >= bytes.len()` writable bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), lock.ptr.cast::<u8>(), bytes.len());
            }
        }
    }
    // SAFETY: Clipboard is open and `hglobal` is unlocked. On success, Windows owns `hglobal`.
    if let Err(e) = unsafe { SetClipboardData(format, Some(HANDLE(hglobal.0))) } {
        // SAFETY: On failure, caller retains ownership of `hglobal` and must free it.
        unsafe {
            let _ = GlobalFree(Some(hglobal));
        }
        return Err(S2Error::Adapter(format!(
            "SetClipboardData({format}) failed: {e}"
        )));
    }
    Ok(())
}

fn write_unicode_text(text: &str) -> Result<(), S2Error> {
    let wide = to_wide(text);
    // SAFETY: `wide` is a valid `u16` slice; viewing it as raw bytes is safe.
    let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };
    write_hglobal_format(CF_UNICODETEXT_U32, bytes)
}

fn write_hdrop(uri_list: &str) -> Result<(), S2Error> {
    let paths: Vec<String> = uri_list
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(file_uri_to_path)
        .collect();
    if paths.is_empty() {
        return Err(S2Error::Query {
            domain: "system.clipboard".into(),
            message: "empty file path list for `text/uri-list`".into(),
            hint: "Provide one or more file paths or `file:///` URIs.".into(),
        });
    }

    let drop_files = DROPFILES {
        pFiles: std::mem::size_of::<DROPFILES>() as u32,
        pt: POINT { x: 0, y: 0 },
        fNC: BOOL(0),
        fWide: BOOL(1),
    };
    let mut buf = Vec::new();
    // SAFETY: `DROPFILES` is a plain-old-data C struct with no padding invariants violated on byte read.
    let hdr_bytes = unsafe {
        std::slice::from_raw_parts(
            (&drop_files as *const DROPFILES).cast::<u8>(),
            std::mem::size_of::<DROPFILES>(),
        )
    };
    buf.extend_from_slice(hdr_bytes);
    for p in &paths {
        for u in p.encode_utf16() {
            buf.extend_from_slice(&u.to_ne_bytes());
        }
        buf.extend_from_slice(&0u16.to_ne_bytes());
    }
    // Final double-NUL terminator
    buf.extend_from_slice(&0u16.to_ne_bytes());

    write_hglobal_format(CF_HDROP_U32, &buf)
}

fn enumerate_active_formats() -> Vec<(u32, String, &'static str)> {
    let mut result = Vec::new();
    let mut fmt = 0u32;
    loop {
        // SAFETY: Clipboard is open via `ClipboardGuard`.
        fmt = unsafe { EnumClipboardFormats(fmt) };
        if fmt == 0 {
            break;
        }
        if let Some((mime, kind)) = classify_win32_format(fmt) {
            result.push((fmt, mime, kind));
        }
    }
    result
}

pub fn collect_clipboard_mimes() -> Result<Vec<ClipboardMimeEntry>, S2Error> {
    let _clip = ClipboardGuard::open()?;
    let active = enumerate_active_formats();
    let mut entries: Vec<ClipboardMimeEntry> = Vec::new();
    let mut seen_idx: HashMap<String, usize> = HashMap::new();

    for (fmt, mime, kind) in active {
        let bytes = read_format_payload(fmt, &mime)
            .map(|v| v.len() as u64)
            .unwrap_or(0);
        if let Some(&idx) = seen_idx.get(&mime) {
            if bytes > entries[idx].bytes {
                entries[idx].bytes = bytes;
            }
        } else {
            seen_idx.insert(mime.clone(), entries.len());
            entries.push(ClipboardMimeEntry {
                mime,
                kind: kind.to_owned(),
                bytes,
            });
        }
    }
    Ok(entries)
}

pub fn get_clipboard_mime_report() -> Result<NamespaceReadReport, S2Error> {
    let entries = collect_clipboard_mimes()?;
    Ok(NamespaceReadReport {
        namespace: "system.clipboard.formats".into(),
        kind: NamespaceKind::Collection,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Secret,
        backend: CLIPBOARD_BACKEND.into(),
        value: NamespaceValue::MimeList { entries },
    })
}

fn pick_format_for_mime(active: &[(u32, String, &'static str)], target_mime: &str) -> Option<u32> {
    // Prefer registered `"image/bmp"` / `CF_DIB` over `CF_DIBV5`, `"image/jpeg"` over `"JFIF"`.
    let mut fallback = None;
    for &(fmt, ref mime, _) in active {
        if mime == target_mime {
            if target_mime == "image/bmp" && fmt == CF_DIB_U32 {
                return Some(fmt);
            }
            if target_mime == "image/jpeg"
                && format_name(fmt).is_some_and(|n| n.eq_ignore_ascii_case("image/jpeg"))
            {
                return Some(fmt);
            }
            if fallback.is_none() {
                fallback = Some(fmt);
            }
        }
    }
    fallback
}

pub fn get_clipboard_report(mime_hint: Option<&str>) -> Result<NamespaceReadReport, S2Error> {
    let _clip = ClipboardGuard::open()?;
    let active = enumerate_active_formats();

    let selected: Option<(u32, String)> = if let Some(hint) = mime_hint {
        let norm = normalize_mime(hint);
        if let Some(fmt) = pick_format_for_mime(&active, &norm) {
            Some((fmt, norm))
        } else {
            // Also try matching an unregistered or exact-name registered format directly.
            let reg = register_format(&norm).ok();
            if let Some(fmt) = reg
                && format_available(fmt)
            {
                Some((fmt, norm))
            } else {
                return Err(S2Error::NotFound {
                    domain: "system.clipboard.formats".into(),
                    id: hint.to_owned(),
                });
            }
        }
    } else {
        // Priority order: image/png > image/jpeg > image/bmp > text/uri-list > text/plain > text/html > any
        const PRIORITY: &[&str] = &[
            "image/png",
            "image/jpeg",
            "image/bmp",
            "text/uri-list",
            "text/plain",
            "text/html",
        ];
        let mut chosen = None;
        for &pref in PRIORITY {
            if let Some(fmt) = pick_format_for_mime(&active, pref) {
                chosen = Some((fmt, pref.to_owned()));
                break;
            }
        }
        if chosen.is_none() {
            chosen = active.first().map(|(fmt, mime, _)| (*fmt, mime.clone()));
        }
        chosen
    };

    let Some((fmt, mime)) = selected else {
        return Ok(NamespaceReadReport {
            namespace: "system.clipboard".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Secret,
            backend: CLIPBOARD_BACKEND.into(),
            value: NamespaceValue::Null,
        });
    };

    let raw_bytes = read_format_payload(fmt, &mime)?;
    let byte_len = raw_bytes.len() as u64;
    let is_text = mime.starts_with("text/");
    let (text, preview) = if is_text {
        let decoded = String::from_utf8_lossy(&raw_bytes).into_owned();
        let preview = if decoded.chars().count() > 120 {
            let mut p: String = decoded.chars().take(120).collect();
            p.push_str("...");
            p
        } else {
            decoded.clone()
        };
        (Some(decoded), preview)
    } else {
        (None, format!("<{mime}, {byte_len} bytes>"))
    };

    Ok(NamespaceReadReport {
        namespace: "system.clipboard".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Secret,
        backend: CLIPBOARD_BACKEND.into(),
        value: NamespaceValue::Blob {
            mime,
            bytes: byte_len,
            text,
            preview,
            raw_bytes,
        },
    })
}

pub fn set_clipboard(
    args: &[String],
    blob: Option<(&str, &[u8])>,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let (mime, payload): (String, Vec<u8>) = if let Some((m, data)) = blob {
        (normalize_mime(m), data.to_vec())
    } else {
        let arg0 = args.first().ok_or_else(|| S2Error::Parse {
            message: "missing value or blob payload for `system.clipboard`".into(),
            hint: "Example: `s2 set clipboard.content \"hello\" [text/plain]` or `s2 set clipboard.content --in shot.png image/png`".into(),
        })?;
        let mime = args
            .get(1)
            .map(|m| normalize_mime(m))
            .unwrap_or_else(|| "text/plain".into());
        let bytes = if !mime.starts_with("text/") && Path::new(arg0).is_file() {
            std::fs::read(arg0).map_err(|e| {
                S2Error::Adapter(format!("failed to read clipboard payload `{arg0}`: {e}"))
            })?
        } else {
            arg0.as_bytes().to_vec()
        };
        (mime, bytes)
    };

    let byte_len = payload.len() as u64;
    let preview = if mime.starts_with("text/") {
        let s = String::from_utf8_lossy(&payload);
        s.chars().take(64).collect::<String>()
    } else {
        format!("<{mime}, {byte_len} bytes>")
    };

    let prev_mimes = collect_clipboard_mimes().unwrap_or_default();
    let prev_summary = prev_mimes.first().map(|m| {
        serde_json::json!({
            "mime": m.mime,
            "bytes": m.bytes,
            "formats": prev_mimes.len()
        })
    });

    let native_action = match mime.as_str() {
        "text/plain" => format!("SetClipboardData(CF_UNICODETEXT, {byte_len} bytes)"),
        "text/html" => {
            format!("SetClipboardData(\"HTML Format\" + CF_UNICODETEXT, {byte_len} bytes)")
        }
        "text/uri-list" => format!("SetClipboardData(CF_HDROP, {byte_len} bytes)"),
        "image/png" => format!("SetClipboardData(\"PNG\", {byte_len} bytes)"),
        "image/jpeg" => format!("SetClipboardData(\"image/jpeg\" + \"JFIF\", {byte_len} bytes)"),
        "image/bmp" => format!("SetClipboardData(CF_DIB + \"image/bmp\", {byte_len} bytes)"),
        other => format!("SetClipboardData(\"{other}\", {byte_len} bytes)"),
    };

    if !dry_run {
        let _clip = ClipboardGuard::open()?;
        // SAFETY: Clipboard is open via `ClipboardGuard`.
        unsafe { EmptyClipboard() }
            .map_err(|e| S2Error::Adapter(format!("EmptyClipboard failed: {e}")))?;

        match mime.as_str() {
            "text/plain" => {
                let text = String::from_utf8_lossy(&payload);
                write_unicode_text(&text)?;
            }
            "text/html" => {
                let html = String::from_utf8_lossy(&payload);
                let cf_html = register_format("HTML Format")?;
                let wrapped = wrap_cf_html(&html);
                write_hglobal_format(cf_html, &wrapped)?;
                write_unicode_text(&html)?;
            }
            "text/uri-list" => {
                let list = String::from_utf8_lossy(&payload);
                write_hdrop(&list)?;
            }
            "image/png" => {
                let cf_png = register_format("PNG")?;
                write_hglobal_format(cf_png, &payload)?;
            }
            "image/jpeg" => {
                let cf_jpeg = register_format("image/jpeg")?;
                let cf_jfif = register_format("JFIF")?;
                write_hglobal_format(cf_jpeg, &payload)?;
                write_hglobal_format(cf_jfif, &payload)?;
            }
            "image/bmp" => {
                let dib = strip_bmp_file_header(&payload);
                write_hglobal_format(CF_DIB_U32, dib)?;
                let cf_bmp = register_format("image/bmp")?;
                let full_bmp = wrap_dib_as_bmp(dib);
                write_hglobal_format(cf_bmp, &full_bmp)?;
            }
            custom => {
                let cf_custom = register_format(custom)?;
                write_hglobal_format(cf_custom, &payload)?;
            }
        }
    }

    Ok(NamespaceReceipt {
        namespace: "system.clipboard".into(),
        verb: "set".into(),
        dry_run,
        outcome: if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        }
        .into(),
        backend: CLIPBOARD_BACKEND.into(),
        elevation_required: false,
        elapsed_ms: elapsed_ms(t0),
        previous: prev_summary,
        current: Some(serde_json::json!({
            "mime": mime,
            "bytes": byte_len,
            "preview": preview
        })),
        message: format!(
            "{} clipboard payload ({mime}, {byte_len} bytes)",
            if dry_run {
                "Dry-run plan: would write"
            } else {
                "Wrote"
            }
        ),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 clipboard.mime".into()),
    })
}

pub fn run_clipboard_clear(dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let prev_count = collect_clipboard_mimes().map(|v| v.len()).unwrap_or(0);

    if !dry_run {
        let _clip = ClipboardGuard::open()?;
        // SAFETY: Clipboard is open via `ClipboardGuard`.
        unsafe { EmptyClipboard() }
            .map_err(|e| S2Error::Adapter(format!("EmptyClipboard failed: {e}")))?;
    }

    Ok(NamespaceReceipt {
        namespace: "system.clipboard.clear".into(),
        verb: "run".into(),
        dry_run,
        outcome: if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        }
        .into(),
        backend: CLIPBOARD_BACKEND.into(),
        elevation_required: false,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!({ "formats": prev_count })),
        current: Some(serde_json::json!({ "formats": if dry_run { prev_count } else { 0 } })),
        message: format!(
            "{} all clipboard formats",
            if dry_run {
                "Dry-run plan: would clear"
            } else {
                "Cleared"
            }
        ),
        native_action: Some("OpenClipboard + EmptyClipboard + CloseClipboard".into()),
        inspect_cmd: Some("s2 clipboard.mime".into()),
    })
}
