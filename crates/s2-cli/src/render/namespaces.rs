use super::*;

pub(super) fn render_describe_namespace(desc: &NamespaceDescriptor) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "CAPABILITY: {} ({}, {}, sensitivity={}, backend={})",
        desc.namespace,
        desc.kind.as_str(),
        desc.access.as_str(),
        desc.sensitivity.as_str(),
        desc.backend
    );
    if !desc.monikers.is_empty() {
        let _ = writeln!(out, "  monikers  : {}", desc.monikers);
    }
    let _ = writeln!(out, "  status    : {}", desc.availability.status.as_str());
    if let Some(e)=&desc.availability.evidence {
        let _=writeln!(out,"  evidence  : {} · {} confidence · {}", e.basis,e.confidence,e.source);
        if let Some(g)=&e.gap{
            let _=writeln!(out,"  gap       : {} · {}",g.code,g.explanation);
            if let Some(next)=&g.remediation {let _=writeln!(out,"  optional  : {next}");}
        }
        if let Some(last)=&e.last_known {let _=writeln!(out,"  previous  : {} · {} · {} ms UTC",last.state,last.source,last.observed_at_ms);}
    }
    if !desc.exposure.is_empty() {
        let _ = writeln!(out, "  exposure  : {}", desc.exposure);
    }
    if let Some(ref item_id) = desc.availability.setup_item_id {
        let _ = writeln!(out, "  setup     : {item_id}");
    }
    if let Some(ref reason) = desc.availability.unavailable_reason {
        let _ = writeln!(out, "  reason    : {reason}");
    }
    let _ = writeln!(out, "  type      : {}", desc.value_type);
    let _ = writeln!(out, "  elevation : {}", yes_no(desc.elevation_required));
    let _ = writeln!(out, "  summary   : {}", desc.summary);
    let _ = writeln!(out, "  example   : {}", desc.example);

    if !desc.params.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "PARAMETERS ({}):", desc.params.len());
        let headers = ["POS", "NAME", "TYPE", "REQ", "DESCRIPTION"];
        let right_align = [true, false, false, false, false];
        let rows: Vec<Vec<String>> = desc
            .params
            .iter()
            .map(|p| {
                let req = match (p.required, p.default.as_deref()) {
                    (true, _) => "required".to_owned(),
                    (false, Some(d)) => format!("optional (default={d})"),
                    (false, None) => "optional".to_owned(),
                };
                vec![
                    p.position.to_string(),
                    p.name.clone(),
                    p.value_type.label(),
                    req,
                    clean_single_line(&p.description),
                ]
            })
            .collect();
        out.push_str(&render_table(&headers, &rows, &right_align));
        out.push('\n');
    }

    if !desc.item_properties.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "ITEM PROPERTIES (/<key>.<member>):");
        let headers = ["MEMBER", "TYPE", "ACCESS", "DESCRIPTION"];
        let right_align = [false, false, false, false];
        let rows: Vec<Vec<String>> = desc
            .item_properties
            .iter()
            .map(|ip| {
                vec![
                    format!(".{}", ip.name),
                    ip.value_type.label(),
                    ip.access.as_str().to_owned(),
                    clean_single_line(&ip.description),
                ]
            })
            .collect();
        out.push_str(&render_table(&headers, &rows, &right_align));
        out.push('\n');
    }

    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    let example = desc.example.trim();
    let next_line = if !example.is_empty() {
        format_next(&[example, "s2 capabilities", "s2 describe"])
    } else {
        let get_cmd = format!("s2 get {}", desc.namespace);
        format_next(&[&get_cmd, "s2 capabilities", "s2 describe"])
    };
    out.push_str(&next_line);
    out
}

fn is_text_blob_mime(mime: &str) -> bool {
    let base = mime
        .split(';')
        .next()
        .unwrap_or(mime)
        .trim()
        .to_ascii_lowercase();
    base.starts_with("text/")
        || base == "application/json"
        || base.ends_with("+json")
        || base.ends_with("+xml")
}

/// Renders a safe human-readable summary when binary wire output (`protobuf`, `cbor`, `cbor-seq`)
/// is requested on an interactive terminal without `--out` or `--raw`.
pub fn render_binary_wire_summary(
    entity: &str,
    mime: &str,
    rows: usize,
    bytes: usize,
    ext: &str,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "BINARY WIRE OUTPUT: {entity} ({mime})");
    let _ = writeln!(out, "  rows  : {rows}");
    let _ = writeln!(
        out,
        "  bytes : {} ({bytes} B)",
        format_byte_size(bytes as u64)
    );
    let _ = writeln!(
        out,
        "  note  : binary payload suppressed on interactive terminal — pass --out <file> or --raw (or pipe stdout)"
    );
    out.push('\n');
    let file_hint = format!(
        "s2 {entity} ... --out {}.{ext}",
        entity.replace('.', "_")
    );
    let raw_hint = format!("s2 {entity} ... --raw");
    out.push_str(&format_next(&[&file_hint, &raw_hint]));
    out
}

fn extract_blob_encoder(preview: &str) -> Option<&str> {
    let open = preview.rfind('(')?;
    let close = preview[open..].rfind(')')? + open;
    let inner = &preview[open + 1..close];
    let last = inner.rsplit(',').next()?.trim();
    if !last.is_empty() && last.contains('/') && !last.contains(char::is_whitespace) {
        Some(last)
    } else {
        None
    }
}

fn suggested_blob_filename(namespace: &str, mime: &str) -> String {
    let base = namespace
        .rsplit('.')
        .next()
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('/', "-"))
        .unwrap_or_else(|| "output".into());
    let ext = match mime
        .split(';')
        .next()
        .unwrap_or(mime)
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/bmp" => "bmp",
        "application/pdf" => "pdf",
        _ => "bin",
    };
    format!("{base}.{ext}")
}

fn format_byte_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes >= 1_073_741_824 {
        format!("{:.2} GiB", bytes as f64 / GIB)
    } else if bytes >= 1_048_576 {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn render_namespace_read(report: &NamespaceReadReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} ({}, {}, backend={})",
        report.namespace,
        report.kind.as_str(),
        report.access.as_str(),
        report.backend
    );

    let desc_cmd = format!("s2 describe {}", report.namespace);
    let next_line = match &report.value {
        NamespaceValue::Integer { value } => {
            let _ = writeln!(out, "  value : {value}");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::Float { value } => {
            let _ = writeln!(out, "  value : {value}");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::Bool { value } => {
            let _ = writeln!(out, "  value : {value}");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::String { value } => {
            let _ = writeln!(out, "  value : {value}");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::Color { value } => {
            let _ = writeln!(out, "  color : {value}");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::Path { value, fit } => {
            let _ = writeln!(out, "  path  : {value}");
            if let Some(f) = fit {
                let _ = writeln!(out, "  fit   : {f}");
            }
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::DateTime { value } => {
            let _ = writeln!(out, "  time  : {value}");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::MimeList { entries } => {
            if entries.is_empty() {
                let _ = writeln!(out, "  (empty)");
            } else {
                let headers = ["MIME", "KIND", "BYTES"];
                let right_align = [false, false, true];
                let rows: Vec<Vec<String>> = entries
                    .iter()
                    .map(|e| vec![e.mime.clone(), e.kind.clone(), e.bytes.to_string()])
                    .collect();
                out.push_str(&render_table(&headers, &rows, &right_align));
                out.push('\n');
            }
            format_next(&["s2 get clipboard <mime>", "s2 get clipboard.content --out <file>"])
        }
        NamespaceValue::Blob {
            mime,
            bytes,
            text,
            preview,
            ..
        } => {
            if is_text_blob_mime(mime)
                && let Some(content) = text.as_deref()
            {
                let _ = writeln!(out, "  mime    : {mime}");
                let _ = writeln!(out, "  bytes   : {} ({bytes} B)", format_byte_size(*bytes));
                if content.contains('\n') {
                    let _ = writeln!(out, "  value   :");
                    for line in content.lines() {
                        let _ = writeln!(out, "    {line}");
                    }
                } else {
                    let _ = writeln!(out, "  value   : {content}");
                }
                if report.namespace.starts_with("system.clipboard") {
                    format_next(&["s2 get clipboard.formats", "s2 get clipboard.content --raw"])
                } else {
                    format_next(&[&desc_cmd, "s2 capabilities"])
                }
            } else {
                let _ = writeln!(
                    out,
                    "  mime    : {mime} ({}) — use --out <file> or --raw",
                    format_byte_size(*bytes)
                );
                let _ = writeln!(out, "  bytes   : {bytes}");
                if let Some(encoder) = extract_blob_encoder(preview) {
                    let _ = writeln!(out, "  encoder : {encoder}");
                }
                let _ = writeln!(out, "  preview : {preview}");
                if report.namespace.starts_with("system.clipboard") {
                    format_next(&["s2 get clipboard.content --out <file>", "s2 get clipboard.formats"])
                } else {
                    let file_name = suggested_blob_filename(&report.namespace, mime);
                    let out_cmd = format!("s2 get {} --out {file_name}", report.namespace);
                    let raw_cmd = format!("s2 get {} --raw", report.namespace);
                    format_next(&[&out_cmd, &raw_cmd, &desc_cmd])
                }
            }
        }
        NamespaceValue::Subtree { entries } => {
            if entries.is_empty() {
                let _ = writeln!(out, "  (empty)");
            } else {
                let key_width = entries
                    .keys()
                    .map(|k| k.chars().count())
                    .max()
                    .unwrap_or(0)
                    .max(8);
                for (k, v) in entries {
                    let _ = writeln!(out, "  {k:<key_width$} : {}", format_scalar_value(v));
                }
            }
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::ConsoleScreen(screen) => {
            let enc = if screen.unicode { "unicode" } else { "ascii" };
            let col_mode = if screen.has_color { "color" } else { "mono" };
            let header = format!(
                "CONSOLE: {} ({}x{}, cursor={},{}, {enc}, {col_mode})",
                screen.id, screen.cols, screen.rows, screen.cursor_x, screen.cursor_y
            );
            let border = "─".repeat(header.chars().count().max(48));
            let _ = writeln!(out, "{border}");
            let _ = writeln!(out, "{header}");
            let _ = writeln!(out, "{border}");
            let rows: &[String] = if screen.has_color && !screen.ansi_lines.is_empty() {
                &screen.ansi_lines
            } else {
                &screen.lines
            };
            for line in rows {
                let _ = writeln!(out, "{line}");
            }
            let _ = writeln!(out, "{border}");
            let watch_cmd = if screen.active {
                "s2 watch console".to_owned()
            } else {
                format!("s2 watch console/{}", screen.id)
            };
            format_next(&[
                &watch_cmd,
                "s2 console.vts",
                "s2 console as image/png --out console.png",
            ])
        }
        NamespaceValue::Null => {
            let _ = writeln!(out, "  value : null");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
    };

    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    out.push_str(&next_line);
    out
}

pub(super) fn render_namespace_receipt(receipt: &NamespaceReceipt) -> String {
    let mut out = String::new();
    let mode_tag = if receipt.dry_run { "DRY-RUN" } else { "LIVE" };
    let _ = writeln!(
        out,
        "NAMESPACE RECEIPT: {} {} [{mode_tag}]",
        receipt.namespace, receipt.verb
    );
    let _ = writeln!(
        out,
        "  outcome   : {} (backend={}, elevation_required={}, elapsed={}ms)",
        receipt.outcome, receipt.backend, receipt.elevation_required, receipt.elapsed_ms
    );
    let _ = writeln!(out, "  message   : {}", receipt.message);
    if let Some(ref prev) = receipt.previous {
        let _ = writeln!(out, "  previous  : {}", format_scalar_value(prev));
    }
    if let Some(ref curr) = receipt.current {
        let _ = writeln!(out, "  current   : {}", format_scalar_value(curr));
    }
    if let Some(ref act) = receipt.native_action {
        let _ = writeln!(out, "  native    : {act}");
    }
    if let Some(ref cmd) = receipt.inspect_cmd {
        let _ = writeln!(out, "  inspect   : {cmd}");
    }

    let desc_cmd = format!("s2 describe {}", receipt.namespace);
    let inspect = receipt
        .inspect_cmd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let next_line = if receipt.dry_run {
        match inspect {
            Some(cmd) => format_next(&["drop --dry-run to apply", cmd, &desc_cmd]),
            None => format_next(&["drop --dry-run to apply", &desc_cmd]),
        }
    } else {
        match inspect {
            Some(cmd) => format_next(&[cmd, &desc_cmd, "s2 capabilities"]),
            None => format_next(&[&desc_cmd, "s2 capabilities"]),
        }
    };
    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    out.push_str(&next_line);
    out
}
