use crate::capabilities::capability_unavailable;
use crate::command::{CMD_TIMEOUT, PROBE_TIMEOUT, run_cmd_capture, run_cmd_with_stdin_detached_io};
use crate::probe::{CachedProbe, ClipboardBackend, LinuxNamespaceProbe, resolve_probe};
use s2_engine::S2Error;
use s2_spec::{
    ClipboardMimeEntry, NamespaceAccess, NamespaceKind, NamespacePath, NamespaceReadReport,
    NamespaceReceipt, NamespaceSensitivity, NamespaceValue,
};
use serde_json::json;
use std::collections::BTreeSet;

use std::sync::Mutex;
use std::time::Instant;

pub fn namespace_clipboard_mimes(
    cache: &Mutex<Option<CachedProbe>>,
    host: &str,
) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
    let probe = resolve_probe(cache);
    read_clipboard_mimes_with_probe(&probe, host)
}

/// Classifies a MIME media type into S² clipboard kind (`text` | `image` | `files` | `binary`).
pub fn classify_mime_kind(mime: &str) -> &'static str {
    let low = mime.trim().to_ascii_lowercase();
    let base = low.split(';').next().unwrap_or(&low).trim();
    if matches!(
        base,
        "text/uri-list"
            | "x-special/gnome-copied-files"
            | "x-special/kde-cutselection"
            | "application/x-kde-cutselection"
    ) {
        return "files";
    }
    if base.starts_with("image/") {
        return "image";
    }
    if base.starts_with("text/")
        || matches!(
            base,
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "utf8_string"
                | "string"
                | "text"
        )
    {
        return "text";
    }
    "binary"
}

fn is_text_like_mime(mime: &str) -> bool {
    matches!(classify_mime_kind(mime), "text" | "files")
}

/// Parses `wl-paste --list-types` output into deduplicated [`ClipboardMimeEntry`] rows.
pub fn parse_wl_paste_mime_list(output: &str) -> Vec<ClipboardMimeEntry> {
    let mut seen = BTreeSet::new();
    let mut entries = Vec::new();
    for line in output.lines() {
        let mime = line.trim();
        if mime.is_empty() {
            continue;
        }
        let key = mime.to_ascii_lowercase();
        if seen.insert(key) {
            entries.push(ClipboardMimeEntry {
                mime: mime.to_owned(),
                kind: classify_mime_kind(mime).to_owned(),
                bytes: 0,
            });
        }
    }
    entries
}

/// Parses `xclip -selection clipboard -o -t TARGETS` output, filtering X11 control atoms
/// and normalizing legacy text atoms (`UTF8_STRING`, `STRING`, `TEXT`).
pub fn parse_xclip_targets(output: &str) -> Vec<ClipboardMimeEntry> {
    let mut seen = BTreeSet::new();
    let mut entries = Vec::new();
    for line in output.lines() {
        let token = line.trim();
        if token.is_empty() {
            continue;
        }
        let upper = token.to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "TARGETS"
                | "MULTIPLE"
                | "TIMESTAMP"
                | "SAVE_TARGETS"
                | "DELETE"
                | "INSERT_PROPERTY"
                | "INSERT_SELECTION"
                | "ATOM_PAIR"
                | "COMPOUND_TEXT"
                | "SAVE_TARGETS_ATOM"
        ) {
            continue;
        }

        let normalized = match upper.as_str() {
            "UTF8_STRING" | "STRING" | "TEXT" => "text/plain;charset=utf-8",
            _ if token.contains('/') => token,
            _ => continue,
        };

        let key = normalized.to_ascii_lowercase();
        if seen.insert(key) {
            entries.push(ClipboardMimeEntry {
                mime: normalized.to_owned(),
                kind: classify_mime_kind(normalized).to_owned(),
                bytes: 0,
            });
        }
    }
    entries
}

/// Selects the target MIME type to fetch given available formats and an optional caller hint.
pub fn choose_preferred_mime(available: &[ClipboardMimeEntry], hint: Option<&str>) -> String {
    if let Some(raw_hint) = hint.map(str::trim).filter(|s| !s.is_empty()) {
        let hint_low = raw_hint.to_ascii_lowercase();
        if let Some(exact) = available
            .iter()
            .find(|e| e.mime.eq_ignore_ascii_case(raw_hint))
        {
            return exact.mime.clone();
        }
        if let Some(prefix) = available.iter().find(|e| {
            e.mime
                .split(';')
                .next()
                .is_some_and(|b| b.trim().eq_ignore_ascii_case(&hint_low))
        }) {
            return prefix.mime.clone();
        }
        return raw_hint.to_owned();
    }

    for preferred in ["text/plain;charset=utf-8", "text/plain"] {
        if let Some(found) = available
            .iter()
            .find(|e| e.mime.eq_ignore_ascii_case(preferred))
        {
            return found.mime.clone();
        }
    }
    if let Some(text) = available.iter().find(|e| e.kind == "text") {
        return text.mime.clone();
    }
    if let Some(img) = available
        .iter()
        .find(|e| e.mime.eq_ignore_ascii_case("image/png"))
    {
        return img.mime.clone();
    }
    if let Some(first) = available.first() {
        return first.mime.clone();
    }
    "text/plain;charset=utf-8".to_owned()
}

fn read_clipboard_mimes_with_probe(
    probe: &LinuxNamespaceProbe,
    host: &str,
) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
    match probe.clipboard {
        ClipboardBackend::None => Err(capability_unavailable(
            probe,
            host,
            "system.clipboard.formats",
            "no graphical clipboard session (`wl-paste`/`wl-copy` on Wayland or `xclip`/`xsel` on X11) is available on this host",
        )),
        ClipboardBackend::WaylandWlClip => {
            let out = run_cmd_capture("wl-paste", &["--list-types"], PROBE_TIMEOUT)
                .map_err(S2Error::Adapter)?;
            if !out.success {
                let stderr = String::from_utf8_lossy(&out.stderr).to_ascii_lowercase();
                if stderr.contains("nothing is copied") || stderr.contains("no selection") {
                    return Ok(Vec::new());
                }
                return Err(S2Error::Adapter(format!(
                    "wl-paste --list-types failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            Ok(parse_wl_paste_mime_list(&String::from_utf8_lossy(
                &out.stdout,
            )))
        }
        ClipboardBackend::X11Xclip => {
            let out = run_cmd_capture(
                "xclip",
                &["-selection", "clipboard", "-o", "-t", "TARGETS"],
                PROBE_TIMEOUT,
            )
            .map_err(S2Error::Adapter)?;
            if !out.success {
                return Ok(Vec::new());
            }
            Ok(parse_xclip_targets(&String::from_utf8_lossy(&out.stdout)))
        }
        ClipboardBackend::X11Xsel => {
            let out = run_cmd_capture("xsel", &["--clipboard", "--output"], PROBE_TIMEOUT)
                .map_err(S2Error::Adapter)?;
            if !out.success || out.stdout.is_empty() {
                return Ok(Vec::new());
            }
            Ok(vec![ClipboardMimeEntry {
                mime: "text/plain;charset=utf-8".into(),
                kind: "text".into(),
                bytes: out.stdout.len() as u64,
            }])
        }
    }
}

fn build_clipboard_blob(mime: String, raw_bytes: Vec<u8>) -> NamespaceValue {
    let bytes = raw_bytes.len() as u64;
    let text = if is_text_like_mime(&mime) {
        std::str::from_utf8(&raw_bytes).ok().map(ToOwned::to_owned)
    } else {
        None
    };
    let preview = match &text {
        Some(t) => t.chars().take(120).collect(),
        None => format!("<{mime}, {bytes} bytes>"),
    };
    NamespaceValue::Blob {
        mime,
        bytes,
        text,
        preview,
        raw_bytes,
    }
}

pub(crate) fn get_clipboard_namespace(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
    mime_hint: Option<&str>,
) -> Result<NamespaceReadReport, S2Error> {
    if probe.clipboard == ClipboardBackend::None {
        return Err(capability_unavailable(
            probe,
            host,
            &path.canonical,
            "no graphical clipboard session (`wl-paste`/`wl-copy` on Wayland or `xclip`/`xsel` on X11) is available on this host",
        ));
    }

    let backend = probe.clipboard.label().to_owned();
    match path.canonical.as_str() {
        "system.clipboard.formats" => Ok(NamespaceReadReport {
            namespace: "system.clipboard.formats".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            backend,
            value: NamespaceValue::MimeList {
                entries: read_clipboard_mimes_with_probe(probe, host)?,
            },
        }),
        "system.clipboard" => {
            let available = read_clipboard_mimes_with_probe(probe, host).unwrap_or_default();
            if available.is_empty() && mime_hint.is_none() {
                return Ok(NamespaceReadReport {
                    namespace: "system.clipboard".into(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Rw,
                    sensitivity: NamespaceSensitivity::Secret,
                    backend,
                    value: NamespaceValue::Null,
                });
            }

            let target_mime = choose_preferred_mime(&available, mime_hint);
            let out = match probe.clipboard {
                ClipboardBackend::WaylandWlClip => run_cmd_capture(
                    "wl-paste",
                    &["--type", &target_mime, "--no-newline"],
                    CMD_TIMEOUT,
                )
                .map_err(S2Error::Adapter)?,
                ClipboardBackend::X11Xclip => run_cmd_capture(
                    "xclip",
                    &["-selection", "clipboard", "-o", "-t", &target_mime],
                    CMD_TIMEOUT,
                )
                .map_err(S2Error::Adapter)?,
                ClipboardBackend::X11Xsel => {
                    run_cmd_capture("xsel", &["--clipboard", "--output"], CMD_TIMEOUT)
                        .map_err(S2Error::Adapter)?
                }
                ClipboardBackend::None => unreachable!(),
            };

            if !out.success {
                if let Some(hint) = mime_hint {
                    return Err(S2Error::NotFound {
                        domain: "system.clipboard.formats".into(),
                        id: hint.to_owned(),
                    });
                }
                return Ok(NamespaceReadReport {
                    namespace: "system.clipboard".into(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Rw,
                    sensitivity: NamespaceSensitivity::Secret,
                    backend,
                    value: NamespaceValue::Null,
                });
            }

            Ok(NamespaceReadReport {
                namespace: "system.clipboard".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Secret,
                backend,
                value: build_clipboard_blob(target_mime, out.stdout),
            })
        }
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("clipboard capability `{other}` is not registered on this host"),
        )),
    }
}

pub(crate) fn set_clipboard_namespace(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    blob: Option<(&str, &[u8])>,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if probe.clipboard == ClipboardBackend::None {
        return Err(capability_unavailable(
            probe,
            host,
            &path.canonical,
            "no graphical clipboard session (`wl-paste`/`wl-copy` on Wayland or `xclip`/`xsel` on X11) is available on this host",
        ));
    }

    if path.canonical == "system.clipboard.formats" {
        return Err(S2Error::Query {
            domain: path.canonical.clone(),
            message: "capability `system.clipboard.formats` is read-only (`access=ro`)".into(),
            hint: "Read it with `s2 clipboard.mime`.".into(),
        });
    }
    if path.canonical != "system.clipboard" {
        return Err(capability_unavailable(
            probe,
            host,
            &path.canonical,
            format!("clipboard capability `{}` is not writable", path.canonical),
        ));
    }

    let owned_inline: Vec<u8>;
    let (mime, data): (String, &[u8]) = if let Some((m, bytes)) = blob {
        (m.to_owned(), bytes)
    } else {
        let payload = args.first().ok_or_else(|| S2Error::Parse {
            message: "missing value or blob payload for `system.clipboard`".into(),
            hint: "Example: `s2 set clipboard.content \"hello\" [text/plain]`".into(),
        })?;
        let m = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "text/plain;charset=utf-8".into());
        owned_inline = payload.as_bytes().to_vec();
        (m, &owned_inline)
    };

    let byte_len = data.len() as u64;
    let preview = if is_text_like_mime(&mime) {
        std::str::from_utf8(data)
            .map(|s| s.chars().take(64).collect::<String>())
            .unwrap_or_else(|_| format!("<{mime}, {byte_len} bytes>"))
    } else {
        format!("<{mime}, {byte_len} bytes>")
    };

    let native_action = match probe.clipboard {
        ClipboardBackend::WaylandWlClip => format!("wl-copy --type {mime}"),
        ClipboardBackend::X11Xclip => format!("xclip -selection clipboard -i -t {mime}"),
        ClipboardBackend::X11Xsel => "xsel --clipboard --input".into(),
        ClipboardBackend::None => unreachable!(),
    };
    let backend = probe.clipboard.label().to_owned();

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.clipboard".into(),
            verb: "set".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required: false,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({
                "mime": mime,
                "bytes": byte_len,
                "preview": preview,
            })),
            message: format!(
                "Dry-run plan: would write clipboard payload ({mime}, {byte_len} bytes)"
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 clipboard.mime".into()),
        });
    }

    let started = Instant::now();
    let ok = match probe.clipboard {
        ClipboardBackend::WaylandWlClip => {
            run_cmd_with_stdin_detached_io("wl-copy", &["--type", &mime], data, CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?
        }
        ClipboardBackend::X11Xclip => run_cmd_with_stdin_detached_io(
            "xclip",
            &["-selection", "clipboard", "-i", "-t", &mime],
            data,
            CMD_TIMEOUT,
        )
        .map_err(S2Error::Adapter)?,
        ClipboardBackend::X11Xsel => {
            run_cmd_with_stdin_detached_io("xsel", &["--clipboard", "--input"], data, CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?
        }
        ClipboardBackend::None => unreachable!(),
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    if !ok {
        return Err(S2Error::Adapter(format!(
            "`{native_action}` returned non-zero status"
        )));
    }

    Ok(NamespaceReceipt {
        namespace: "system.clipboard".into(),
        verb: "set".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend,
        elevation_required: false,
        elapsed_ms,
        previous: None,
        current: Some(json!({
            "mime": mime,
            "bytes": byte_len,
            "preview": preview,
        })),
        message: format!("Wrote clipboard payload ({mime}, {byte_len} bytes)"),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 clipboard.mime".into()),
    })
}

pub(crate) fn run_clipboard_clear(
    probe: &LinuxNamespaceProbe,
    host: &str,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if probe.clipboard == ClipboardBackend::None {
        return Err(capability_unavailable(
            probe,
            host,
            "system.clipboard.clear",
            "no graphical clipboard session (`wl-paste`/`wl-copy` on Wayland or `xclip`/`xsel` on X11) is available on this host",
        ));
    }

    let backend = probe.clipboard.label().to_owned();
    let native_action = match probe.clipboard {
        ClipboardBackend::WaylandWlClip => "wl-copy --clear".to_owned(),
        ClipboardBackend::X11Xclip => "xclip -selection clipboard -i </dev/null".to_owned(),
        ClipboardBackend::X11Xsel => "xsel --clipboard --clear".to_owned(),
        ClipboardBackend::None => unreachable!(),
    };

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.clipboard.clear".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required: false,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({"formats": 0})),
            message: "Dry-run plan: would clear all clipboard formats".into(),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 clipboard.mime".into()),
        });
    }

    let started = Instant::now();
    let ok = match probe.clipboard {
        ClipboardBackend::WaylandWlClip => {
            run_cmd_capture("wl-copy", &["--clear"], CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?
                .success
        }
        ClipboardBackend::X11Xclip => run_cmd_with_stdin_detached_io(
            "xclip",
            &["-selection", "clipboard", "-i"],
            &[],
            CMD_TIMEOUT,
        )
        .map_err(S2Error::Adapter)?,
        ClipboardBackend::X11Xsel => {
            run_cmd_capture("xsel", &["--clipboard", "--clear"], CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?
                .success
        }
        ClipboardBackend::None => unreachable!(),
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    if !ok {
        return Err(S2Error::Adapter(format!(
            "`{native_action}` failed to clear clipboard"
        )));
    }

    Ok(NamespaceReceipt {
        namespace: "system.clipboard.clear".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend,
        elevation_required: false,
        elapsed_ms,
        previous: None,
        current: Some(json!({"formats": 0})),
        message: "Cleared all clipboard formats".into(),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 clipboard.mime".into()),
    })
}
