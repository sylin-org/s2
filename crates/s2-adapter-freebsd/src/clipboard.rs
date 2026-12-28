use crate::probe::FreeBsdNamespaceProbe;
use s2_engine::S2Error;

pub(crate) const BACKEND: &str = "none";

pub(crate) fn owns(path: &str) -> bool {
    path == "system.clipboard" || path.starts_with("system.clipboard.")
}

pub(crate) fn unavailable(probe: &FreeBsdNamespaceProbe, host: &str, path: &str) -> S2Error {
    crate::capabilities::capability_unavailable(
        probe,
        host,
        path,
        "Select a supported read operation in an authorized Wayland or X11 session with wl-paste, xclip or xsel",
    )
}

use s2_media::ffmpeg::process::executable;
use s2_spec::{
    ClipboardMimeEntry, NamespaceAccess, NamespaceKind, NamespaceReadReport, NamespaceSensitivity,
    NamespaceValue,
};

pub(crate) fn provider() -> Option<&'static str> {
    let present = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if present("WAYLAND_DISPLAY") {
        return executable("wl-paste").map(|_| "wl-paste");
    }
    if !present("DISPLAY") {
        return None;
    }
    ["xclip", "xsel"]
        .into_iter()
        .find(|t| executable(t).is_some())
}

fn run(host: &str, tool: &str, args: &[&str]) -> Result<Vec<u8>, S2Error> {
    const LIMIT: usize = 8 * 1024 * 1024;
    let fail = || S2Error::CapabilityUnavailable {
        namespace: "system.clipboard.content".into(),
        host: host.into(),
        reason:
            "Clipboard unavailable. Check session authorization, helper and selected MIME type."
                .into(),
        siblings: vec![],
    };
    let path = executable(tool).ok_or_else(fail)?;
    let out = crate::cmd::run_cmd_capture_bounded(
        path.to_str().ok_or_else(fail)?,
        args,
        crate::cmd::PROBE_TIMEOUT,
        LIMIT + 1,
    )
    .map_err(|_| fail())?;
    if !out.success || out.stdout.len() > LIMIT {
        return Err(fail());
    }
    Ok(out.stdout)
}
fn select(host: &str) -> Result<&'static str, S2Error> {
    provider().ok_or_else(|| S2Error::CapabilityUnavailable {
        namespace: "system.clipboard".into(),
        host: host.into(),
        reason: "Run inside an authorized display session with wl-paste, xclip or xsel.".into(),
        siblings: vec![],
    })
}
pub(crate) fn formats(host: &str) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
    let tool = select(host)?;
    if tool == "xsel" {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.clipboard.formats".into(),
            host: host.into(),
            reason: "xsel can read text but cannot enumerate X11 targets. Install xclip.".into(),
            siblings: vec!["system.clipboard.content".into()],
        });
    }
    let raw = run(
        host,
        tool,
        if tool == "xclip" {
            &["-selection", "clipboard", "-o", "-t", "TARGETS"]
        } else {
            &["--list-types"]
        },
    )?;
    let mut names = std::collections::BTreeSet::new();
    Ok(String::from_utf8_lossy(&raw)
        .lines()
        .map(str::trim)
        .filter_map(|t| {
            let mime = match t {
                "UTF8_STRING" | "STRING" | "TEXT" => "text/plain",
                t if t.contains('/') => t,
                _ => return None,
            };
            if !names.insert(mime.to_owned()) {
                return None;
            }
            let kind = if mime.starts_with("text/") {
                "text"
            } else if mime.starts_with("image/") {
                "image"
            } else {
                "binary"
            };
            Some(ClipboardMimeEntry {
                mime: mime.into(),
                kind: kind.into(),
                bytes: 0,
            })
        })
        .collect())
}
pub(crate) fn read(
    host: &str,
    path: &str,
    hint: Option<&str>,
) -> Result<NamespaceReadReport, S2Error> {
    let tool = select(host)?;
    let (kind, value) = match path {
        "system.clipboard.formats" => (
            NamespaceKind::Collection,
            NamespaceValue::MimeList {
                entries: formats(host)?,
            },
        ),
        "system.clipboard" | "system.clipboard.content" => {
            let mime = hint.unwrap_or("text/plain");
            let raw_bytes = match tool {
                "wl-paste" => run(host, tool, &["--no-newline", "--type", mime])?,
                "xclip" if mime.contains('/') => run(
                    host,
                    tool,
                    &[
                        "-selection",
                        "clipboard",
                        "-o",
                        "-t",
                        if mime == "text/plain" {
                            "UTF8_STRING"
                        } else {
                            mime
                        },
                    ],
                )?,
                "xsel" if mime.starts_with("text/plain") => {
                    run(host, tool, &["--clipboard", "--output"])?
                }
                _ => {
                    return Err(S2Error::NotFound {
                        domain: "system.clipboard.formats".into(),
                        id: mime.into(),
                    });
                }
            };
            let text = std::str::from_utf8(&raw_bytes)
                .ok()
                .filter(|_| mime.starts_with("text/"))
                .map(str::to_owned);
            let preview = text
                .as_ref()
                .map(|s| s.chars().take(120).collect())
                .unwrap_or_default();
            (
                NamespaceKind::Property,
                NamespaceValue::Blob {
                    mime: mime.into(),
                    bytes: raw_bytes.len() as u64,
                    text,
                    raw_bytes,
                    preview,
                },
            )
        }
        _ => {
            return Err(S2Error::CapabilityUnavailable {
                namespace: path.into(),
                host: host.into(),
                reason: "Only clipboard contents and formats are readable.".into(),
                siblings: vec!["system.clipboard.content".into()],
            });
        }
    };
    Ok(NamespaceReadReport {
        namespace: path.into(),
        kind,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Secret,
        backend: tool.into(),
        value,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::FreeBsdAdapter;
    use s2_engine::{DesktopAdapter, MetaAdapter};
    use s2_spec::NamespacePath;

    #[test]
    fn clipboard_is_neither_advertised_nor_accessible() {
        let adapter =
            FreeBsdAdapter::with_namespace_probe(FreeBsdNamespaceProbe::headless_no_audio());
        assert!(
            !adapter
                .namespace_capabilities()
                .iter()
                .any(|d| owns(&d.namespace))
        );
        let path = NamespacePath::parse("system.clipboard").unwrap();
        let clear = NamespacePath::parse("system.clipboard.clear").unwrap();
        let secret = "clipboard-test-payload";
        for error in [
            adapter.namespace_clipboard_mimes().unwrap_err(),
            adapter.namespace_get(&path, None).unwrap_err(),
            adapter
                .namespace_set(&path, &[], Some(("text/plain", secret.as_bytes())), false)
                .unwrap_err(),
            adapter.namespace_run(&clear, &[], true).unwrap_err(),
        ] {
            assert!(matches!(error, S2Error::CapabilityUnavailable { .. }));
            assert!(!format!("{error:?}").contains(secret));
        }
    }
}
