use super::*;

pub(super) fn render_query_result(
    domain: &str,
    archetype: &str,
    count: usize,
    total_unfiltered: usize,
    rows: &[Value],
    details: bool,
    explicit_select: Option<&[String]>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{} ({archetype})", domain.to_ascii_uppercase());

    if rows.is_empty() {
        let _ = writeln!(out, "  (no matching rows)");
    } else if rows.len() == 1 && rows[0].is_object() {
        // Single-row vertical key-value card: show EVERY field untruncated!
        let flat = flatten_object_ordered(&rows[0], domain, explicit_select);
        let key_width = flat
            .iter()
            .map(|(k, _)| k.chars().count())
            .max()
            .unwrap_or(0);
        for (k, v) in flat {
            let formatted = format_card_value(&k, &v);
            let _ = writeln!(out, "  {k:<key_width$} : {formatted}");
        }
    } else {
        // Multi-row aligned table view.
        let flattened_rows: Vec<HashMap<String, Value>> = rows
            .iter()
            .map(|row| {
                let mut map = HashMap::new();
                collect_flat_map(row, None, &mut map);
                map
            })
            .collect();

        let columns = choose_table_columns(domain, &flattened_rows, details, explicit_select);
        if columns.is_empty() {
            for r in rows {
                let _ = writeln!(out, "  {}", format_scalar_value(r));
            }
        } else {
            let headers: Vec<&str> = columns.iter().map(String::as_str).collect();
            let right_align: Vec<bool> = columns
                .iter()
                .map(|col| is_numeric_column(col, &flattened_rows))
                .collect();

            let truncate_long = !details && explicit_select.is_none();
            let table_rows: Vec<Vec<String>> = flattened_rows
                .iter()
                .map(|row_map| {
                    columns
                        .iter()
                        .map(|col| {
                            let val = row_map.get(col).unwrap_or(&Value::Null);
                            format_table_cell(col, val, truncate_long)
                        })
                        .collect()
                })
                .collect();

            out.push_str(&render_table(&headers, &table_rows, &right_align));
            out.push('\n');
        }
    }

    let _ = writeln!(out, "rows: {count} (of {total_unfiltered} total)");
    out
}

pub(super) fn query_result_next_line(domain: &str, rows: &[Value], subject: Subject<'_>) -> String {
    if domain == "system.peer.inventory" {
        let first_id = rows
            .first()
            .and_then(|row| row.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if let Some(id) = first_id {
            let peer_doctor = format!("s2 fleet/{id} doctor");
            subject.next(&[
                &peer_doctor,
                "s2 fleet/all doctor",
                "s2 watch system.peer.inventory",
            ])
        } else {
            subject.next(&["s2 fleet/all doctor", "s2 watch system.peer.inventory"])
        }
    } else if domain == "system.capability.inventory" {
        subject.next(&["s2 describe <resource>", "s2 describe", "s2 this"])
    } else if !matches!(s2_spec::ResourcePath::resolve(domain),Some(r) if r.node().keyed_watch()) {
        let desc_cmd = format!("s2 describe {domain}");
        subject.next(&[&desc_cmd, "s2 capability.inventory"])
    } else {
        let desc_cmd = format!("s2 describe {domain}");
        let watch_cmd = format!("s2 watch {domain}");
        subject.next(&[&desc_cmd, &watch_cmd, "s2 doctor"])
    }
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
    let file_hint = format!("s2 {entity} ... --out {}.{ext}", entity.replace('.', "_"));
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
    let base = s2_spec::NamespacePath::parse(namespace)
        .ok()
        .and_then(|p| p.item_key)
        .map(|id| {
            format!(
                "{base}-{}",
                id.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_")
            )
        })
        .unwrap_or(base);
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

pub(super) fn render_namespace_read(report: &NamespaceReadReport, subject: Subject<'_>) -> String {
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
            subject.next(&[&desc_cmd, "s2 capability.inventory"])
        }
        NamespaceValue::Float { value } => {
            let _ = writeln!(out, "  value : {value}");
            subject.next(&[&desc_cmd, "s2 capability.inventory"])
        }
        NamespaceValue::Bool { value } => {
            let _ = writeln!(out, "  value : {value}");
            subject.next(&[&desc_cmd, "s2 capability.inventory"])
        }
        NamespaceValue::String { value } => {
            let _ = writeln!(out, "  value : {value}");
            subject.next(&[&desc_cmd, "s2 capability.inventory"])
        }
        NamespaceValue::Color { value } => {
            let _ = writeln!(out, "  color : {value}");
            subject.next(&[&desc_cmd, "s2 capability.inventory"])
        }
        NamespaceValue::Path { value, fit } => {
            let _ = writeln!(out, "  path  : {value}");
            if let Some(f) = fit {
                let _ = writeln!(out, "  fit   : {f}");
            }
            subject.next(&[&desc_cmd, "s2 capability.inventory"])
        }
        NamespaceValue::DateTime { value } => {
            let _ = writeln!(out, "  time  : {value}");
            subject.next(&[&desc_cmd, "s2 capability.inventory"])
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
            subject.next(&[
                "s2 get clipboard.content <mime>",
                "s2 get clipboard.content --out <file>",
            ])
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
                    subject.next(&["s2 get clipboard.formats", "s2 get clipboard.content --raw"])
                } else {
                    subject.next(&[&desc_cmd, "s2 capability.inventory"])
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
                    subject.next(&[
                        "s2 get clipboard.content --out <file>",
                        "s2 get clipboard.formats",
                    ])
                } else {
                    let file_name = suggested_blob_filename(&report.namespace, mime);
                    let out_cmd = format!("s2 get {} --out {file_name}", report.namespace);
                    let raw_cmd = format!("s2 get {} --raw", report.namespace);
                    subject.next(&[&out_cmd, &raw_cmd, &desc_cmd])
                }
            }
        }
        NamespaceValue::Subtree { entries } => {
            if s2_spec::Catalog::lookup(&report.namespace).is_some_and(|n| !n.ops.is_empty())
                && let Some(text) = super::receipt::operation_report(
                    &report.namespace,
                    json!(entries),
                    false,
                    subject,
                )
            {
                return text;
            }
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
            subject.next(&[&desc_cmd, "s2 capability.inventory"])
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
                "s2 watch console.screen".to_owned()
            } else {
                format!("s2 watch console[{}].screen", screen.id)
            };
            subject.next(&[
                &watch_cmd,
                "s2 console.inventory",
                "s2 console.screen as image/png --out console.png",
            ])
        }
        NamespaceValue::Null => {
            let _ = writeln!(out, "  value : null");
            subject.next(&[&desc_cmd, "s2 capability.inventory"])
        }
    };

    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    out.push_str(&next_line);
    out
}
