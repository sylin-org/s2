use super::*;

// ============================================================================
// Column Selection, Flattening & Table Alignment Helpers
// ============================================================================

fn default_columns_for_domain(domain: &str) -> Option<&'static [&'static str]> {
    match domain {
        "system.condition.inventory" => Some(&["id", "state", "severity", "confidence", "evidence"]),
        "system.peer.inventory" => Some(&[
            "id",
            "trust",
            "os",
            "arch",
            "cpu_cores",
            "dram_mb",
            "vram_mb",
            "storage_gb",
            "health",
            "anomalies",
            "address",
            "port",
            "mode",
        ]),
        "system.compute.memory.inventory" => Some(&[
            "id",
            "medium",
            "adapter",
            "used_mb",
            "available_mb",
            "total_mb",
            "usage_ratio",
            "pressure",
        ]),
        "system.storage.volume.inventory" => Some(&[
            "id",
            "mount",
            "label",
            "filesystem",
            "bus",
            "available_mb",
            "total_mb",
            "usage_ratio",
            "pressure",
            "vss_capable",
        ]),
        "system.device.inventory" => Some(&[
            "id",
            "class",
            "name",
            "binding",
            "port.connector",
            "link_detail",
            "bus.bottlenecked",
            "parent_id",
            "export_target",
            "driver_service",
        ]),
        "system.service.inventory" => Some(&[
            "id",
            "status",
            "category",
            "pid",
            "working_set_mb",
            "exposure",
            "dependents_running",
            "description",
        ]),
        "system.process.inventory" => Some(&[
            "id",
            "name",
            "working_set_mb",
            "private_mb",
            "threads",
            "memory_share",
            "parent_pid",
        ]),
        "system.network.socket.inventory" => Some(&[
            "protocol",
            "local_addr",
            "port",
            "state",
            "exposure",
            "pid",
            "process_name",
        ]),
        "system.metric.inventory" => Some(&[
            "id",
            "subsystem",
            "utilization_ratio",
            "pressure",
            "current_value",
            "capacity_value",
            "unit",
            "detail",
        ]),
        "system.capability.inventory" => Some(&[
            "namespace",
            "monikers",
            "kind",
            "access",
            "status",
            "exposure",
            "value_type",
            "backend",
            "summary",
        ]),
        "system.audio.inventory"
        | "system.audio.playback.inventory"
        | "system.audio.recording.inventory" => Some(&[
            "id",
            "name",
            "direction",
            "is_default",
            "connected",
            "volume",
            "muted",
        ]),
        "system.clipboard.formats" => Some(&["mime", "kind", "bytes"]),
        "system.console.inventory" => Some(&[
            "id",
            "index",
            "active",
            "cols",
            "rows",
            "unicode",
            "readable",
            "device_path",
        ]),
        _ => None,
    }
}

fn schema_column_order(domain: &str) -> Vec<String> {
    ResourcePath::resolve(domain)
        .and_then(schema_for_domain)
        .or_else(|| namespace_collection_schema(domain))
        .map(|s| s.columns.iter().map(|c| c.path.join(".")).collect())
        .unwrap_or_default()
}

pub(super) fn choose_table_columns(
    domain: &str,
    rows: &[HashMap<String, Value>],
    details: bool,
    explicit_select: Option<&[String]>,
) -> Vec<String> {
    // 1. Caller explicitly passed `select f1,f2,...`: honor exact order.
    if let Some(sel) = explicit_select
        && !sel.is_empty()
    {
        return sel.to_vec();
    }

    // Collect every key actually present across rows.
    let mut present: HashSet<String> = HashSet::new();
    for row in rows {
        for k in row.keys() {
            present.insert(k.clone());
        }
    }

    // 2. Default concise summary columns when `!details`.
    if !details
        && let Some(defaults) = default_columns_for_domain(domain)
    {
        let matched: Vec<String> = defaults
            .iter()
            .filter(|col| present.contains(**col))
            .map(|col| (*col).to_owned())
            .collect();
        if !matched.is_empty() {
            return matched;
        }
    }

    // 3. Full columns (`details`, unknown domain, or aggregate/group rows): schema order + sorted extras.
    let mut cols = Vec::new();
    let mut seen = HashSet::new();
    for col in schema_column_order(domain) {
        if present.contains(&col) && seen.insert(col.clone()) {
            cols.push(col);
        }
    }
    let mut extras: Vec<String> = present
        .into_iter()
        .filter(|k| !seen.contains(k))
        .collect();
    extras.sort();
    cols.extend(extras);
    cols
}

pub(super) fn flatten_object_ordered(
    row: &Value,
    domain: &str,
    explicit_select: Option<&[String]>,
) -> Vec<(String, Value)> {
    let mut map = HashMap::new();
    collect_flat_map(row, None, &mut map);

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    if let Some(sel) = explicit_select
        && !sel.is_empty()
    {
        for col in sel {
            if let Some(v) = map.get(col)
                && seen.insert(col.clone())
            {
                out.push((col.clone(), v.clone()));
            }
        }
    }

    for col in schema_column_order(domain) {
        if let Some(v) = map.get(&col)
            && seen.insert(col.clone())
        {
            out.push((col, v.clone()));
        }
    }

    let mut extras: Vec<String> = map
        .keys()
        .filter(|k| !seen.contains(*k))
        .cloned()
        .collect();
    extras.sort();
    for k in extras {
        if let Some(v) = map.get(&k) {
            out.push((k, v.clone()));
        }
    }

    out
}

pub(super) fn collect_flat_map(val: &Value, prefix: Option<&str>, out: &mut HashMap<String, Value>) {
    match val {
        Value::Object(map) => {
            if map.is_empty() {
                if let Some(p) = prefix {
                    out.insert(p.to_owned(), Value::Object(serde_json::Map::new()));
                }
                return;
            }
            for (k, v) in map {
                let next_key = match prefix {
                    Some(p) => format!("{p}.{k}"),
                    None => k.clone(),
                };
                if v.is_object() {
                    collect_flat_map(v, Some(&next_key), out);
                } else {
                    out.insert(next_key, v.clone());
                }
            }
        }
        other => {
            if let Some(p) = prefix {
                out.insert(p.to_owned(), other.clone());
            }
        }
    }
}

fn is_ratio_column(col: &str) -> bool {
    matches!(
        col,
        "usage_ratio" | "memory_share" | "utilization_ratio"
    )
}

pub(super) fn is_numeric_column(col: &str, rows: &[HashMap<String, Value>]) -> bool {
    if is_ratio_column(col) {
        return true;
    }
    let mut saw_non_null = false;
    for r in rows {
        if let Some(v) = r.get(col) {
            match v {
                Value::Null => {}
                Value::Number(_) => saw_non_null = true,
                _ => return false,
            }
        }
    }
    saw_non_null
}

pub(super) fn format_card_value(col: &str, val: &Value) -> String {
    if is_ratio_column(col)
        && let Some(f) = val.as_f64()
    {
        return format!("{:.1}% ({:.4})", f * 100.0, f);
    }
    match val {
        Value::Null => "-".to_owned(),
        Value::String(s) if s.trim().is_empty() => "-".to_owned(),
        Value::String(s) => clean_single_line(s),
        other => format_scalar_value(other),
    }
}

pub(super) fn format_table_cell(col: &str, val: &Value, truncate_long: bool) -> String {
    if is_ratio_column(col)
        && let Some(f) = val.as_f64()
    {
        return format!("{:.1}%", f * 100.0);
    }
    let raw = match val {
        Value::Null => "-".to_owned(),
        Value::String(s) if s.trim().is_empty() => "-".to_owned(),
        Value::String(s) => clean_single_line(s),
        other => format_scalar_value(other),
    };
    if !truncate_long {
        return raw;
    }
    let max_len = match col {
        "description" => Some(56),
        "name" | "detail" => Some(44),
        "adapter" | "display_name" => Some(36),
        "binary_path" | "exe_path" | "native_instance_id" => Some(48),
        _ => None,
    };
    match max_len {
        Some(limit) => truncate_cell(&raw, limit),
        None => raw,
    }
}

pub(super) fn format_scalar_value(val: &Value) -> String {
    match val {
        Value::Null => "-".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                format!("{f:.2}")
            } else {
                n.to_string()
            }
        }
        Value::String(s) => clean_single_line(s),
        Value::Array(arr) => {
            let items: Vec<String> = arr.iter().map(format_scalar_value).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Object(_) => val.to_string(),
    }
}

pub(super) fn render_table(headers: &[&str], rows: &[Vec<String>], right_align: &[bool]) -> String {
    let col_count = headers.len();
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate().take(col_count) {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }

    let mut out = String::new();
    // Header line
    write_table_line(&mut out, headers, &widths, right_align);
    out.push('\n');
    // Separator line
    let seps: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
    let sep_refs: Vec<&str> = seps.iter().map(String::as_str).collect();
    write_table_line(&mut out, &sep_refs, &widths, &vec![false; col_count]);

    for row in rows {
        out.push('\n');
        let cell_refs: Vec<&str> = (0..col_count)
            .map(|i| row.get(i).map(String::as_str).unwrap_or("-"))
            .collect();
        write_table_line(&mut out, &cell_refs, &widths, right_align);
    }

    out
}

fn write_table_line(out: &mut String, cells: &[&str], widths: &[usize], right_align: &[bool]) {
    let last_idx = cells.len().saturating_sub(1);
    for (i, (&cell, &width)) in cells.iter().zip(widths.iter()).enumerate() {
        if i > 0 {
            out.push_str("  ");
        }
        let align_right = right_align.get(i).copied().unwrap_or(false);
        let len = cell.chars().count();
        let pad = width.saturating_sub(len);
        if align_right {
            for _ in 0..pad {
                out.push(' ');
            }
            out.push_str(cell);
        } else {
            out.push_str(cell);
            // Avoid trailing whitespace on the last column.
            if i < last_idx {
                for _ in 0..pad {
                    out.push(' ');
                }
            }
        }
    }
}

// ============================================================================
// Formatting Utilities
// ============================================================================

pub(super) fn format_next(items: &[&str]) -> String {
    format!("next: {}", items.join("  |  "))
}

pub(super) fn format_blast_radius_preview(total_count: usize, services: &[String], max_items: usize) -> String {
    if services.is_empty() || max_items == 0 {
        return String::new();
    }
    let shown: Vec<&str> = services
        .iter()
        .take(max_items)
        .map(String::as_str)
        .collect();
    let remaining = total_count.max(services.len()).saturating_sub(shown.len());
    if remaining > 0 {
        format!("{}, ... (+{remaining} more)", shown.join(", "))
    } else {
        shown.join(", ")
    }
}

pub(super) fn format_receipt_outcome(outcome: ReceiptOutcome) -> &'static str {
    match outcome {
        ReceiptOutcome::planned_dry_run => "planned_dry_run",
        ReceiptOutcome::converged => "converged",
        ReceiptOutcome::already_satisfied => "already_satisfied",
        ReceiptOutcome::elevation_required => "elevation_required",
        ReceiptOutcome::timeout_unconverged => "timeout_unconverged",
        ReceiptOutcome::unsupported_backend => "unsupported_backend",
        ReceiptOutcome::failed => "failed",
    }
}

pub(super) fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem = secs % 60;

    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m {rem}s")
    } else if mins > 0 {
        format!("{mins}m {rem}s")
    } else {
        format!("{rem}s")
    }
}

pub(super) fn format_signed_mib(delta: i64) -> String {
    if delta > 0 {
        format!("+{delta} MiB")
    } else {
        format!("{delta} MiB")
    }
}

pub(super) fn format_mib(mb: u64) -> String {
    if mb >= 1_048_576 {
        format!("{:.2} TiB", (mb as f64) / 1_048_576.0)
    } else if mb >= 1024 {
        format!("{:.1} GiB", (mb as f64) / 1024.0)
    } else {
        format!("{mb} MiB")
    }
}

pub(super) fn format_gib(gib: f64) -> String {
    if gib >= 1024.0 {
        format!("{:.2} TiB", gib / 1024.0)
    } else {
        format!("{gib:.1} GiB")
    }
}

pub(super) fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

pub(super) fn clean_single_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn truncate_cell(s: &str, max_chars: usize) -> String {
    let clean = clean_single_line(s);
    let count = clean.chars().count();
    if count <= max_chars {
        return clean;
    }
    if max_chars <= 3 {
        return clean.chars().take(max_chars).collect();
    }
    let mut truncated: String = clean.chars().take(max_chars - 3).collect();
    truncated.push_str("...");
    truncated
}

pub(super) fn trim_trailing_newline(mut s: String) -> String {
    while s.ends_with('\n') {
        s.pop();
    }
    s
}
