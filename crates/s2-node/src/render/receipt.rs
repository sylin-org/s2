use super::*;

fn receipt_header(resource: &str, verb: impl std::fmt::Display, dry_run: bool) -> String {
    let mode = if dry_run { "PLAN" } else { "LIVE" };
    format!("RECEIPT: {resource} {verb} [{mode}]\n")
}

pub(super) fn render_mutation(r: &MutationReceipt, subject: Subject<'_>) -> String {
    let target = if r.entity_id.contains('.') {
        format!("service[{}]", r.entity_id)
    } else {
        format!("service/{}", r.entity_id)
    };
    let mut out = receipt_header(&target, &r.verb, r.dry_run);
    let _ = writeln!(
        out,
        "  outcome       : {} (converged: {})",
        format_receipt_outcome(r.outcome),
        r.converged
    );
    let _ = writeln!(
        out,
        "  transition    : {} -> {} (expected: {})",
        r.pre_status, r.post_status, r.expected_status
    );
    let _ = writeln!(
        out,
        "  backend       : {} | elevation_required: {} | elapsed: {}ms",
        r.backend, r.elevation_required, r.elapsed_ms
    );
    if r.blast_radius_count > 0 {
        let noun = if r.verb.eq_ignore_ascii_case("disable") {
            if r.blast_radius_count == 1 {
                "autostart dependent service"
            } else {
                "autostart dependent services"
            }
        } else if r.blast_radius_count == 1 {
            "running dependent service"
        } else {
            "running dependent services"
        };
        let preview = format_blast_radius_preview(r.blast_radius_count, &r.blast_radius, 10);
        if preview.is_empty() {
            let _ = writeln!(out, "  blast_radius  : {} {noun}", r.blast_radius_count);
        } else {
            let _ = writeln!(
                out,
                "  blast_radius  : {} {noun} [{preview}]",
                r.blast_radius_count
            );
        }
    }
    if let Some(impact) = &r.impact {
        if impact.coverage != CoverageState::Available {
            let reason = impact
                .coverage_reason
                .as_deref()
                .unwrap_or("dependency lookup unavailable");
            let _ = writeln!(
                out,
                "  impact        : UNKNOWN (coverage={}: {reason})",
                impact.coverage.as_str()
            );
        } else {
            let mut immediate_parts = Vec::new();
            if !impact.immediate_confirmed.is_empty() {
                let preview = format_blast_radius_preview(
                    impact.immediate_confirmed.len(),
                    &impact.immediate_confirmed,
                    10,
                );
                immediate_parts.push(format!(
                    "{} confirmed [{preview}]",
                    impact.immediate_confirmed.len()
                ));
            }
            if !impact.immediate_potential.is_empty() {
                let preview = format_blast_radius_preview(
                    impact.immediate_potential.len(),
                    &impact.immediate_potential,
                    10,
                );
                immediate_parts.push(format!(
                    "{} potential [{preview}]",
                    impact.immediate_potential.len()
                ));
            }
            if !immediate_parts.is_empty() {
                let _ = writeln!(out, "  impact (now)  : {}", immediate_parts.join(" | "));
            }

            let mut next_boot_parts = Vec::new();
            if !impact.next_boot_confirmed.is_empty() {
                let preview = format_blast_radius_preview(
                    impact.next_boot_confirmed.len(),
                    &impact.next_boot_confirmed,
                    10,
                );
                next_boot_parts.push(format!(
                    "{} confirmed [{preview}]",
                    impact.next_boot_confirmed.len()
                ));
            }
            if !impact.next_boot_potential.is_empty() {
                let preview = format_blast_radius_preview(
                    impact.next_boot_potential.len(),
                    &impact.next_boot_potential,
                    10,
                );
                next_boot_parts.push(format!(
                    "{} potential [{preview}]",
                    impact.next_boot_potential.len()
                ));
            }
            if !next_boot_parts.is_empty() {
                let _ = writeln!(out, "  impact (boot) : {}", next_boot_parts.join(" | "));
            }
        }
    }
    if !r.horizontal_routes.is_empty() {
        let _ = writeln!(
            out,
            "  horizontal_routes : {}",
            r.horizontal_routes.join(", ")
        );
    }
    let _ = writeln!(out, "  message       : {}", r.message);
    if !r.native_action.is_empty() {
        let _ = writeln!(out, "  native_action : {}", r.native_action);
    }
    if !r.inspect_native.is_empty() {
        let _ = writeln!(out, "  inspect       : {}", r.inspect_native);
    }
    out.push('\n');
    let watch_cmd = format!("s2 watch {target}");
    let next_line = if r.dry_run {
        subject.next(&[&format!("s2 {target} do {}", r.verb), &watch_cmd])
    } else {
        let service_cmd = format!("s2 {target}");
        subject.next(&[&service_cmd, &watch_cmd, "s2 doctor"])
    };
    out.push_str(&next_line);
    out
}

pub(super) fn render_batch(
    mode: BatchMode,
    results: &[S2Response],
    subject: Subject<'_>,
) -> String {
    let mode_label = match mode {
        BatchMode::Sequential => "sequential",
        BatchMode::Concurrent => "concurrent",
    };
    let mut out = String::new();
    let total = results.len();
    let _ = writeln!(out, "BATCH ({mode_label}, {total} steps)");
    for (idx, step) in results.iter().enumerate() {
        let _ = writeln!(out, "--- step {}/{total} ---", idx + 1);
        out.push_str(&render_for(step, subject));
        out.push('\n');
    }
    trim_trailing_newline(out)
}

#[derive(serde::Deserialize)]
struct Change {
    setting: String,
    from: String,
    to: String,
}
#[derive(serde::Deserialize)]
struct Plan {
    provider: String,
    operation: String,
    checkpoint: bool,
    settings: std::collections::BTreeMap<String, String>,
    changes: Vec<Change>,
    warnings: Vec<String>,
    blockers: Vec<String>,
}
pub(super) fn operation_report(
    path: &str,
    v: Value,
    preview: bool,
    subject: Subject<'_>,
) -> Option<String> {
    let name = "power.policy";
    let policy = "system.power.policy";
    let p = serde_json::from_value::<Plan>(v).ok()?;
    let inspect = path == policy && p.operation == "inspect";
    if !inspect
        && !s2_spec::Catalog::bindings()
            .any(|b| b.subject == policy && b.action == path && b.verb == p.operation)
    {
        return None;
    }
    let mut out = format!(
        "{name} · {} · {}\n",
        p.provider,
        if preview {
            "preview"
        } else if inspect {
            "current"
        } else {
            "verified"
        }
    );
    if inspect {
        for (k, v) in p.settings {
            let _ = writeln!(out, "  {k:<40} {v}");
        }
    } else if p.changes.is_empty() {
        out.push_str("  No native setting changes required.\n");
    } else {
        for c in p.changes {
            let _ = writeln!(out, "  {}   {} → {}", c.setting, c.from, c.to);
        }
    }
    for w in p.warnings {
        let _ = writeln!(out, "  Note  {w}");
    }
    for b in &p.blockers {
        let _ = writeln!(out, "  Blocked  {b}");
    }
    if p.checkpoint {
        out.push_str("  Prior policy saved on this machine.\n");
    }
    if preview && p.blockers.is_empty() {
        if let Some(cmd) = subject.command(&format!("s2 {name} do {}", p.operation)) {
            let _ = write!(out, "Apply with {cmd}");
        }
    } else if !preview {
        let next = if p.checkpoint { "restore" } else { "awake" };
        if let Some(cmd) = subject.command(&format!("s2 {name} plan {next}")) {
            let _ = writeln!(out, "Preview with {cmd}");
        }
    }
    Some(out)
}

pub(super) fn render_namespace_receipt(receipt: &NamespaceReceipt, subject: Subject<'_>) -> String {
    if receipt.namespace.starts_with("system.power.policy.")
        && let Some(current) = receipt.current.clone()
        && let Some(text) = operation_report(&receipt.namespace, current, receipt.dry_run, subject)
    {
        return text;
    }
    let verb = s2_spec::Catalog::bindings()
        .find(|b| b.action == receipt.namespace)
        .map_or(receipt.verb.as_str(), |b| b.verb);
    let mut out = receipt_header(&receipt.namespace, verb, receipt.dry_run);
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
    if let Some(cmd) = receipt
        .inspect_cmd
        .as_deref()
        .and_then(|s| subject.command(s))
    {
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
            Some(cmd) => {
                subject.next(&["use do for actions or set for assignments", cmd, &desc_cmd])
            }
            None => subject.next(&["use do for actions or set for assignments", &desc_cmd]),
        }
    } else {
        match inspect {
            Some(cmd) => subject.next(&[cmd, &desc_cmd, "s2 capability.inventory"]),
            None => subject.next(&[&desc_cmd, "s2 capability.inventory"]),
        }
    };
    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    out.push_str(&next_line);
    out
}

pub(super) fn render_selection(
    r: &s2_spec::SelectionActionReceipt,
    subject: Subject<'_>,
) -> String {
    let mut text = format!(
        "{} {} {} [{}]\n{}\n",
        r.source,
        if r.mode == s2_spec::ActionMode::Plan {
            "plan"
        } else {
            "do"
        },
        r.verb,
        r.outcome,
        r.summary
    );
    for item in &r.items {
        let _ = writeln!(text, "  {}  {:?}  {}", item.key, item.outcome, item.message);
        for step in &item.steps {
            text.push_str(&render_mutation(step, subject));
            text.push('\n');
        }
    }
    if let Some(transaction) = &r.transaction_receipt {
        text.push_str(&render_namespace_receipt(transaction, subject));
    }
    text
}
